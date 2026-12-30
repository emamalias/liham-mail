//! What outlives the window: the mail engine, and telling about new mail.

use crate::app::{Mail, Quit};
use crate::{Start, instance, sound};
use futures::StreamExt;
use futures::channel::mpsc::UnboundedReceiver;
use futures::channel::oneshot;
use gpui_kit::component::TitleBar;
use gpui_kit::*;
use liham_engine::{AccountId, Engine, Event, MessageId, Status};
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Go on as the newly installed version after quitting.
pub static RESTART: AtomicBool = AtomicBool::new(false);

pub enum Mailbox {
    Opening,
    Failed(String),
    Ready(Arc<Engine>),
}

enum Shown {
    No,
    Soon,
    Yes(AnyWindowHandle),
}

pub struct Session {
    pub mailbox: Mailbox,
    /// The last word on each account, for a window that opens later.
    pub status: HashMap<AccountId, Status>,
    window: Shown,
    mail: Option<WeakEntity<Mail>>,
    /// An email to open as soon as there is a window for it.
    wanted: Option<MessageId>,
    /// Started without a window.
    hidden: bool,
}

struct Current(Entity<Session>);
impl Global for Current {}

pub fn current(cx: &App) -> Entity<Session> {
    cx.global::<Current>().0.clone()
}

/// Whether Liham goes on without its window.
pub fn stays(cx: &App) -> bool {
    let s = current(cx);
    let s = s.read(cx);
    match &s.mailbox {
        Mailbox::Ready(engine) => !engine.is_demo() && engine.store().setting("background").as_deref() == Some("on"),
        Mailbox::Opening => s.hidden,
        Mailbox::Failed(_) => false,
    }
}

/// `asked` has an item each time Liham is started again while it runs.
pub fn start(demo: bool, hidden: bool, asked: Option<UnboundedReceiver<()>>, cx: &mut App) {
    let session =
        cx.new(|_| Session { mailbox: Mailbox::Opening, status: HashMap::new(), window: Shown::No, mail: None, wanted: None, hidden });
    cx.set_global(Current(session.clone()));
    cx.on_window_closed(|cx, id| {
        let session = current(cx);
        if !matches!(&session.read(cx).window, Shown::Yes(w) if w.window_id() == id) {
            return;
        }
        session.update(cx, |s, _| {
            s.window = Shown::No;
            s.mail = None;
        });
        if !stays(cx) {
            cx.quit();
        }
    })
    .detach();
    if let Some(mut asked) = asked {
        cx.spawn(async move |cx| {
            while asked.next().await.is_some() {
                cx.update(|cx| if instance::updated() { restart(cx) } else { show(None, cx) });
            }
        })
        .detach();
    }
    // For the whole program, so it works wherever the focus is. The window is
    // busy while it hands out a key, hence later.
    cx.on_action(|_: &Quit, cx| cx.defer(quit));
    // The window opens at once. The keyring may first ask for a password, so
    // the mail store is opened meanwhile.
    let opening = cx.background_spawn(async move { if demo { Engine::demo() } else { Engine::open() } });
    cx.spawn(async move |cx| {
        let mut events = match opening.await {
            Ok((engine, events)) => {
                cx.update(|cx| {
                    session.update(cx, |s, cx| {
                        s.mailbox = Mailbox::Ready(Arc::new(engine));
                        cx.notify();
                    })
                });
                events
            }
            Err(e) => {
                let why = format!("{e:#}");
                let unseen = cx.update(|cx| {
                    session.update(cx, |s, cx| {
                        s.mailbox = Mailbox::Failed(why.clone());
                        cx.notify();
                        matches!(s.window, Shown::No)
                    })
                });
                if unseen {
                    // Nothing to run for. Say so, and let the next start try again.
                    let gone = notice("Liham can't check your mail".into(), why);
                    let _ = futures::future::select(gone, cx.background_executor().timer(Duration::from_secs(1))).await;
                    cx.update(|cx| {
                        if matches!(session.read(cx).window, Shown::No) {
                            cx.quit();
                        }
                    });
                }
                return;
            }
        };
        while let Some(first) = events.next().await {
            // Take everything that is waiting, so a sync redraws once.
            let mut batch = vec![first];
            while let Ok(e) = events.try_recv() {
                batch.push(e);
            }
            cx.update(|cx| handle(batch, cx));
            cx.background_executor().timer(Duration::from_millis(30)).await;
        }
    })
    .detach();
    if !hidden {
        show(None, cx);
    }
}

fn quit(cx: &mut App) {
    let s = current(cx).read(cx);
    let mut now = true;
    if let (Shown::Yes(window), Some(mail)) = (&s.window, s.mail.clone()) {
        let asked = window.update(cx, |_, window, cx| mail.update(cx, |mail, cx| mail.may_quit(window, cx)));
        now = asked.ok().and_then(Result::ok).unwrap_or(true);
    }
    if now {
        cx.quit();
    }
}

/// Makes way for the version that was installed since we started.
fn restart(cx: &mut App) {
    if RESTART.swap(true, Ordering::Relaxed) {
        return;
    }
    if let Some(mail) = current(cx).read(cx).mail.clone() {
        let _ = mail.update(cx, |mail, cx| mail.keep_place(cx));
    }
    quit(cx);
}

fn handle(batch: Vec<Event>, cx: &mut App) {
    let session = current(cx);
    let s = session.read(cx);
    let Mailbox::Ready(engine) = &s.mailbox else { return };
    let (engine, mail) = (engine.clone(), s.mail.clone());
    let window = if let Shown::Yes(w) = s.window { Some(w) } else { None };
    let looking = window.is_some_and(|w| w.update(cx, |_, window, _| window.is_window_active()).unwrap_or(false));
    let on = |key: &str| engine.store().setting(key).as_deref() != Some("off");
    for e in &batch {
        match e {
            Event::Status(id, status) => session.update(cx, |s, _| {
                s.status.insert(*id, status.clone());
            }),
            Event::NewMail { message, count, from, subject, .. } if !looking && !engine.is_demo() && on("notify") => {
                let title = if *count > 1 { format!("{count} new emails") } else { from.clone() };
                show_when_clicked(notice(title, subject.clone()), Some(*message), cx);
                if on("sound") {
                    sound::chime();
                }
            }
            // With a window, the window says it.
            Event::SendFailed { reason, .. } if window.is_none() => {
                show_when_clicked(notice("Your email wasn't sent".into(), reason.clone()), None, cx);
            }
            _ => {}
        }
    }
    if let (Some(window), Some(mail)) = (window, mail) {
        let _ = window.update(cx, |_, window, cx| mail.update(cx, |mail, cx| mail.handle(batch, window, cx)));
    }
}

fn show_when_clicked(clicked: oneshot::Receiver<()>, message: Option<MessageId>, cx: &mut App) {
    cx.spawn(async move |cx| {
        // Dropped when the notification goes away without a click.
        if clicked.await.is_ok() {
            cx.update(|cx| show(message, cx));
        }
    })
    .detach();
}

/// Brings the window forward, or opens one, with that email in it.
pub fn show(message: Option<MessageId>, cx: &mut App) {
    let session = current(cx);
    let s = session.read(cx);
    match s.window {
        Shown::Yes(window) => {
            let mail = s.mail.clone();
            let _ = window.update(cx, |_, window, cx| {
                window.activate_window();
                match (message, mail) {
                    (Some(id), Some(mail)) => {
                        let _ = mail.update(cx, |mail, cx| mail.open_notified(id, window, cx));
                    }
                    (Some(id), None) => session.update(cx, |s, _| s.wanted = Some(id)),
                    _ => {}
                }
            });
        }
        Shown::Soon => session.update(cx, |s, _| s.wanted = message.or(s.wanted)),
        Shown::No => {
            session.update(cx, |s, _| {
                s.window = Shown::Soon;
                s.wanted = message;
            });
            let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(820.), px(520.))),
                app_id: Some("liham".into()),
                titlebar: Some(TitlebarOptions { title: Some("Liham".into()), ..TitleBar::title_bar_options() }),
                ..TitleBar::window_options()
            };
            let opened = gpui_kit::open_window(options, cx, move |window, cx| {
                let handle = window.window_handle();
                session.update(cx, |s, _| s.window = Shown::Yes(handle));
                cx.new(|cx| Start::new(window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(e) = opened.await {
                    eprintln!("Couldn't open a window: {e:#}");
                    cx.update(|cx| {
                        current(cx).update(cx, |s, _| s.window = Shown::No);
                        if !stays(cx) {
                            cx.quit();
                        }
                    });
                }
            })
            .detach();
            cx.activate(true);
        }
    }
}

/// The mailbox is on screen: it gets the events from now on.
pub fn attach(mail: &Entity<Mail>, window: &mut Window, cx: &mut App) {
    let wanted = current(cx).update(cx, |s, _| {
        s.mail = Some(mail.downgrade());
        s.wanted.take()
    });
    if let Some(id) = wanted {
        mail.update(cx, |mail, cx| mail.open_notified(id, window, cx));
    }
}

/// Shows a notification. The answer arrives when it is clicked.
fn notice(title: String, text: String) -> oneshot::Receiver<()> {
    let (clicked, answer) = oneshot::channel();
    std::thread::spawn(move || {
        let markup = notify_rust::get_capabilities().is_ok_and(|c| c.iter().any(|c| c == "body-markup"));
        let shown = notify_rust::Notification::new()
            .appname("Liham")
            .icon("liham")
            .summary(&title)
            .body(&if markup { plain_body(&text) } else { text })
            .action("default", "Open")
            // We play our own, so a desktop that has one shouldn't add to it.
            .hint(notify_rust::Hint::SuppressSound(true))
            .show();
        match shown {
            Ok(shown) => shown.wait_for_action(|action| {
                if action == "default" {
                    let _ = clicked.send(());
                }
            }),
            Err(e) => eprintln!("Couldn't show a notification: {e}"),
        }
    });
    answer
}

/// The sender wrote the subject, so it must not become links or formatting.
fn plain_body(subject: &str) -> String {
    subject.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}
