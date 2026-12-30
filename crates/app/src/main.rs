extern crate gpui_kit as gpui;

mod app;
mod autostart;
mod compose;
mod icons;
mod instance;
mod mailview;
mod preview;
mod reader;
mod session;
mod setup;
mod sound;
mod theme;
mod util;

use gpui_kit::*;
use instance::Claim;
use session::Mailbox;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Liham, a mail client\n\nUsage: liham [--background | --demo]\n\n  --background   Start without a window, to tell you about new mail.\n  --demo         Open a sample mailbox. Nothing is saved and nothing is sent."
        );
        return;
    }
    let demo = args.iter().any(|a| a == "--demo");
    let hidden = !demo && args.iter().any(|a| a == "--background");
    let asked = match demo {
        true => None,
        false => match liham_engine::engine::data_dir().and_then(|dir| instance::claim(&dir, !hidden)) {
            Ok(Claim::First(asked)) => Some(asked),
            Ok(Claim::Running) => return,
            Err(e) => {
                eprintln!("{e:#}");
                std::process::exit(1);
            }
        },
    };
    gpui_kit::application().with_assets(icons::Assets).with_quit_mode(QuitMode::Explicit).run(move |cx| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
        theme::apply(theme::Appearance::System, None, cx);
        app::bind_keys(cx);
        session::start(demo, hidden, asked, cx);
    });
    if session::RESTART.load(std::sync::atomic::Ordering::Relaxed) {
        instance::become_installed();
    }
}

/// What the window shows: the mailbox, or why it isn't there yet.
struct Start {
    slow: bool,
    mail: Option<Entity<app::Mail>>,
}

impl Start {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = session::current(cx);
        cx.observe_in(&session, window, |this, _, window, cx| {
            this.fill(window, cx);
            cx.notify();
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
            let _ = this.update(cx, |this, cx| {
                this.slow = true;
                cx.notify();
            });
        })
        .detach();
        let mut this = Start { slow: false, mail: None };
        this.fill(window, cx);
        this
    }

    fn fill(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let session = session::current(cx);
        let Mailbox::Ready(engine) = &session.read(cx).mailbox else { return };
        if self.mail.is_none() {
            let (engine, status) = (engine.clone(), session.read(cx).status.clone());
            let mail = cx.new(|cx| app::Mail::new(engine, status, window, cx));
            session::attach(&mail, window, cx);
            self.mail = Some(mail);
        }
    }
}

impl Render for Start {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{ActiveTheme as _, v_flex};
        let t = cx.theme();
        if let Some(mail) = &self.mail {
            return mail.clone().into_any_element();
        }
        let (title, text) = match &session::current(cx).read(cx).mailbox {
            Mailbox::Failed(why) => ("Liham can't open your mail", why.clone()),
            _ if !self.slow => return div().size_full().bg(t.sidebar).into_any_element(),
            _ => (
                "Opening your mail",
                "Waiting for the system keyring. If it asks for a password, that is the one that unlocks your mail on this computer."
                    .to_string(),
            ),
        };
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .bg(t.background)
            .text_color(t.foreground)
            .child(
                v_flex()
                    .w(px(480.))
                    .max_w(relative(0.9))
                    .gap_3()
                    .child(div().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(div().text_size(px(14.)).line_height(px(21.)).text_color(t.muted_foreground).child(text)),
            )
            .into_any_element()
    }
}
