//! Adding an account, or giving an existing one a new password.

use crate::icons::I;
use crate::util;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use liham_engine::*;
use std::sync::Arc;

/// Named in the engine's hint for Google accounts.
const GOOGLE_PAGE: &str = "myaccount.google.com/apppasswords";

pub enum SetupEvent {
    Done(AccountId),
    Cancelled,
}

pub struct Setup {
    engine: Arc<Engine>,
    /// Set when only the password has to be entered again.
    existing: Option<Account>,
    /// Whether there is a mailbox to go back to.
    can_cancel: bool,
    name: Entity<InputState>,
    email: Entity<InputState>,
    password: Entity<InputState>,
    imap: Server,
    smtp: Server,
    username: Entity<InputState>,
    manual: bool,
    hint: Option<&'static str>,
    hint_for: String,
    busy: Option<&'static str>,
    error: Option<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<SetupEvent> for Setup {}

/// The fields that describe one server.
struct Server {
    incoming: bool,
    host: Entity<InputState>,
    port: Entity<InputState>,
    /// None leaves it to us.
    security: Option<Security>,
}

const CHOICES: [(&str, Option<Security>); 4] =
    [("Auto", None), ("SSL/TLS", Some(Security::Tls)), ("STARTTLS", Some(Security::StartTls)), ("None", Some(Security::Plain))];

fn usual_port(incoming: bool, security: Option<Security>) -> u16 {
    match (incoming, security) {
        (true, None | Some(Security::Tls)) => 993,
        (true, _) => 143,
        (false, None | Some(Security::Tls)) => 465,
        (false, _) => 587,
    }
}

/// An empty port means the usual one. "host:port" is understood too.
fn parse_server(host: &str, port: &str, usual: u16) -> Result<(String, u16), String> {
    let (host, port) = match host.trim().rsplit_once(':') {
        Some((h, p)) if port.trim().is_empty() => (h, p),
        _ => (host.trim(), port.trim()),
    };
    if host.is_empty() || host.contains(|c: char| c.is_whitespace() || c == ':' || c == '/') {
        return Err("Fill in both servers, for example imap.example.com.".into());
    }
    let port = match port {
        "" => usual,
        p => p.parse().ok().filter(|p| *p > 0).ok_or(format!("“{p}” isn't a valid port."))?,
    };
    Ok((host.into(), port))
}

impl Server {
    fn new(incoming: bool, window: &mut Window, cx: &mut Context<Setup>) -> Server {
        let host = if incoming { "imap.example.com" } else { "smtp.example.com" };
        Server {
            incoming,
            host: cx.new(|cx| InputState::new(window, cx).placeholder(host)),
            port: cx.new(|cx| InputState::new(window, cx).placeholder(usual_port(incoming, None).to_string())),
            security: None,
        }
    }

    fn typed(&self, cx: &App) -> Result<(String, u16, Option<Security>), String> {
        let (host, port) =
            parse_server(&self.host.read(cx).value(), &self.port.read(cx).value(), usual_port(self.incoming, self.security))?;
        Ok((host, port, self.security))
    }

    fn fill(&mut self, s: &ServerConfig, window: &mut Window, cx: &mut Context<Setup>) {
        self.host.update(cx, |i, cx| i.set_value(s.host.clone(), window, cx));
        self.port.update(cx, |i, cx| i.set_value(s.port.to_string(), window, cx));
        self.security = Some(s.security);
    }

    /// Moves along to the usual port, unless an unusual one was typed.
    fn choose(&mut self, security: Option<Security>, window: &mut Window, cx: &mut Context<Setup>) {
        self.security = security;
        let port = self.port.read(cx).value().trim().to_string();
        let usual = usual_port(self.incoming, security).to_string();
        if security.is_some() && ["", "993", "143", "465", "587"].contains(&port.as_str()) {
            self.port.update(cx, |i, cx| i.set_value(usual, window, cx));
        }
    }

    /// Without encryption, to another computer.
    fn exposed(&self, cx: &App) -> bool {
        self.security == Some(Security::Plain) && !net::is_loopback(self.host.read(cx).value().trim())
    }
}

impl Setup {
    pub fn new(engine: Arc<Engine>, existing: Option<Account>, can_cancel: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let name = input("Shown to people you write to", window, cx);
        let email = input("you@example.com", window, cx);
        let password = cx.new(|cx| InputState::new(window, cx).masked(true));
        let imap = Server::new(true, window, cx);
        let smtp = Server::new(false, window, cx);
        let username = input("Same as your email address", window, cx);
        if let Some(a) = &existing {
            let c = a.config.clone();
            email.update(cx, |s, cx| s.set_value(c.email, window, cx));
            password.update(cx, |s, cx| s.focus(window, cx));
        } else {
            email.update(cx, |s, cx| s.focus(window, cx));
        }
        let mut subs = vec![];
        for i in [&name, &email, &password, &imap.host, &imap.port, &smtp.host, &smtp.port, &username] {
            subs.push(cx.subscribe_in(i, window, |this, _, e: &InputEvent, window, cx| match e {
                InputEvent::PressEnter { .. } => this.submit(window, cx),
                InputEvent::Change => {
                    this.error = None;
                    cx.notify();
                }
                _ => {}
            }));
        }
        // Say early that an app password is needed, before the wrong one is typed.
        subs.push(cx.subscribe(&email, |this, input, e: &InputEvent, cx| {
            let email = input.read(cx).value().trim().to_string();
            match e {
                InputEvent::Change => {
                    this.hint = email.rsplit_once('@').and_then(|(_, domain)| autoconfig::hint(domain));
                    this.hint_for.clear();
                }
                // Other domains take a moment to look up.
                InputEvent::Blur if this.hint.is_none() => this.look_up_hint(email, cx),
                _ => {}
            }
        }));
        // An address at your own domain can still live at a well-known provider.
        let hint = existing.as_ref().and_then(|a| autoconfig::hint(a.config.imap.host.trim_start_matches("imap.")));
        Setup {
            engine,
            existing,
            can_cancel,
            name,
            email,
            password,
            imap,
            smtp,
            username,
            manual: false,
            hint,
            hint_for: String::new(),
            busy: None,
            error: None,
            _subs: subs,
        }
    }

    fn look_up_hint(&mut self, email: String, cx: &mut Context<Self>) {
        if self.engine.is_demo() || !email.contains('.') || !email.contains('@') || self.hint_for == email {
            return;
        }
        self.hint_for = email.clone();
        self.hint = None;
        let found = self.engine.discover(email.clone());
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                if this.hint_for == email {
                    this.hint = found.ok().flatten().and_then(|d| d.hint);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        let value = |e: &Entity<InputState>, cx: &App| e.read(cx).value().trim().to_string();
        let email = value(&self.email, cx);
        let password = Zeroizing::new(self.password.read(cx).value().to_string());
        let valid = email.split_once('@').is_some_and(|(a, b)| !a.is_empty() && b.contains('.')) && !email.contains(char::is_whitespace);
        if !valid {
            self.error = Some("Enter your full email address.".into());
            return cx.notify();
        }
        if password.is_empty() {
            self.error = Some("Enter your password.".into());
            return cx.notify();
        }
        let typed = if self.manual {
            match (self.imap.typed(cx), self.smtp.typed(cx)) {
                (Ok(i), Ok(s)) => Some((i, s)),
                (Err(e), _) | (_, Err(e)) => {
                    self.error = Some(e);
                    return cx.notify();
                }
            }
        } else {
            None
        };
        let username = Some(value(&self.username, cx)).filter(|u| !u.is_empty() && self.manual).unwrap_or(email.clone());
        let name = value(&self.name, cx);
        let (engine, existing) = (self.engine.clone(), self.existing.clone());
        self.error = None;
        self.busy = Some(if typed.is_some() || existing.is_some() { "Signing in…" } else { "Finding your mail servers…" });
        cx.notify();
        cx.spawn_in(window, async move |this, cx| {
            let mut found = None;
            let result = async {
                let config = match (&existing, typed) {
                    (Some(a), _) => a.config.clone(),
                    (None, servers) => {
                        let (imap, smtp) = match servers {
                            Some((i, s)) => {
                                let secure = async |(host, port, security): (String, u16, Option<Security>)| {
                                    let security = match security {
                                        Some(s) => s,
                                        None => engine.detect(host.clone(), port).await?,
                                    };
                                    anyhow::Ok(ServerConfig { host, port, security })
                                };
                                (secure(i).await?, secure(s).await?)
                            }
                            None => {
                                let d = engine.discover(email.clone()).await?.unwrap_or_else(|| autoconfig::guess(&email));
                                found = Some((d.imap.clone(), d.smtp.clone()));
                                let _ = this.update(cx, |this, cx| {
                                    this.hint = d.hint;
                                    this.busy = Some("Signing in…");
                                    cx.notify();
                                });
                                (d.imap, d.smtp)
                            }
                        };
                        AccountConfig { email, display_name: name, username, imap, smtp, signature: String::new() }
                    }
                };
                let password = autoconfig::tidy_password(&config.imap.host, &password);
                engine.verify(config.clone(), password.clone()).await?;
                match existing {
                    Some(a) => engine.update_password(&a, password).map(|_| a.id),
                    None => engine.add_account(config, password),
                }
            }
            .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = None;
                match result {
                    Ok(id) => {
                        this.password.update(cx, |s, cx| s.set_value("", window, cx));
                        cx.emit(SetupEvent::Done(id));
                    }
                    Err(e) => {
                        this.error = Some(format!("{e:#}"));
                        // Show what was tried, so it can be corrected.
                        if let Some((imap, smtp)) = found {
                            this.manual = true;
                            this.imap.fill(&imap, window, cx);
                            this.smtp.fill(&smtp, window, cx);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}

fn field(label: &'static str, input: Input, busy: bool) -> Div {
    v_flex().gap_1p5().child(div().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(label)).child(input.disabled(busy))
}

impl Setup {
    fn render_server(&self, s: &Server, cx: &mut Context<Self>) -> Div {
        let busy = self.busy.is_some();
        let incoming = s.incoming;
        let (label, port, id) = if incoming {
            ("Incoming mail (IMAP)", "Incoming port", "imap-security")
        } else {
            ("Outgoing mail (SMTP)", "Outgoing port", "smtp-security")
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .child(field(label, Input::new(&s.host).aria_label(label), busy).flex_1().min_w_0())
                    .child(field("Port", Input::new(&s.port).aria_label(port), busy).w(px(80.)).flex_none()),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().text_size(px(13.)).text_color(cx.theme().muted_foreground).child("Security"))
                    .children(CHOICES.iter().enumerate().map(|(i, &(name, security))| {
                        Button::new((id, i)).outline().small().label(name).selected(s.security == security).disabled(busy).on_click(
                            cx.listener(move |this, _, window, cx| {
                                let s = if incoming { &mut this.imap } else { &mut this.smtp };
                                s.choose(security, window, cx);
                                this.error = None;
                                cx.notify();
                            }),
                        )
                    })),
            )
            .when(s.exposed(cx), |d| {
                d.child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(cx.theme().danger)
                        .child("Not encrypted: others on the network can read your password and mail."),
                )
            })
    }
}

impl Render for Setup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let busy = self.busy.is_some();
        let field = |label: &'static str, input: Input| field(label, input.aria_label(label), busy);
        let again = self.existing.is_some();
        let exposed = self.manual && (self.imap.exposed(cx) || self.smtp.exposed(cx));
        let (title, intro) = if again {
            ("Sign in again", "Your mail server refused the saved password. Enter it again, or create a new one.")
        } else {
            ("Add your email", "Works with Gmail, iCloud, Fastmail, your own domain and any other IMAP mailbox.")
        };
        div().size_full().bg(t.background).child(
            v_flex()
                .size_full()
                .items_center()
                .child(
                    v_flex()
                        .w(px(420.))
                        .pt(px(72.))
                        .pb(px(48.))
                        .gap_5()
                        .child(
                            v_flex()
                                .gap_2()
                                .child(div().text_size(px(26.)).line_height(px(32.)).font_weight(FontWeight::SEMIBOLD).child(title))
                                .child(div().text_size(px(15.)).line_height(px(22.)).text_color(t.muted_foreground).child(intro)),
                        )
                        .when(!again, |d| d.child(field("Your name", Input::new(&self.name))))
                        .child(field("Email address", Input::new(&self.email).disabled(again)))
                        .child(field("Password", Input::new(&self.password).mask_toggle()))
                        .when_some(self.hint, |d, hint| {
                            d.child(div().p_3().rounded(t.radius).bg(t.muted).text_size(px(13.)).line_height(px(19.)).child(util::text("hint", hint)).when(hint.contains(GOOGLE_PAGE), |d| {
                                d.child(
                                    h_flex().pt_2().child(
                                        Button::new("app-password")
                                            .outline()
                                            .small()
                                            .label("Create an app password")
                                            .on_click(|_, _, cx| cx.open_url(&format!("https://{GOOGLE_PAGE}"))),
                                    ),
                                )
                            }))
                        })
                        .when(self.manual, |d| {
                            d.child(self.render_server(&self.imap, cx))
                                .child(self.render_server(&self.smtp, cx))
                                .child(field("User name", Input::new(&self.username)))
                        })
                        .when_some(self.error.clone(), |d, e| {
                            d.child(
                                h_flex()
                                    .items_start()
                                    .gap_2()
                                    .text_size(px(13.))
                                    .line_height(px(19.))
                                    .text_color(t.danger)
                                    .child(div().pt(px(2.)).child(Icon::new(I::CircleAlert).size(px(15.))))
                                    .child(div().flex_1().min_w_0().child(util::text("error", e))),
                            )
                        })
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("continue")
                                        .primary()
                                        .label(self.busy.unwrap_or(if again { "Sign in" } else { "Add account" }))
                                        .loading(busy)
                                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                                )
                                .when(self.can_cancel, |d| {
                                    d.child(
                                        Button::new("cancel")
                                            .ghost()
                                            .label("Cancel")
                                            .disabled(busy)
                                            .on_click(cx.listener(|_, _, _, cx| cx.emit(SetupEvent::Cancelled))),
                                    )
                                })
                                .child(div().flex_1())
                                .when(!again && !self.manual, |d| {
                                    d.child(Button::new("manual").ghost().small().label("Enter servers myself").on_click(cx.listener(
                                        |this, _, _, cx| {
                                            this.manual = true;
                                            cx.notify();
                                        },
                                    )))
                                }),
                        )
                        .child(
                            h_flex()
                                .items_start()
                                .gap_2()
                                .pt_2()
                                .text_size(px(12.))
                                .line_height(px(18.))
                                .text_color(t.muted_foreground)
                                .child(div().pt(px(2.)).child(Icon::new(I::LockKeyhole).size(px(14.))))
                                .child(div().flex_1().min_w_0().child(
                                    if exposed {
                                        "Your password goes into this computer's keyring and is only sent to your mail server."
                                    } else {
                                        "Your password goes into this computer's keyring and is only sent to your mail server, over an encrypted connection."
                                    },
                                )),
                        ),
                )
                .overflow_y_scrollbar(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn reads_the_server_fields() {
        let ok = |h: &str, p: u16| Ok((h.to_string(), p));
        assert_eq!(parse_server(" mail.x.org ", "", 993), ok("mail.x.org", 993));
        assert_eq!(parse_server("mail.x.org", "1143", 993), ok("mail.x.org", 1143));
        assert_eq!(parse_server("mail.x.org:587", "", 465), ok("mail.x.org", 587));
        assert!(parse_server("", "993", 993).is_err());
        assert!(parse_server("x", "abc", 993).is_err() && parse_server("x", "0", 993).is_err());
        assert!(parse_server("https://x", "", 993).is_err());
        assert_eq!((usual_port(true, Some(Security::StartTls)), usual_port(false, None)), (143, 465));
    }
}
