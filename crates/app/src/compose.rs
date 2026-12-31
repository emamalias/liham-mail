//! Writing mail, in a panel that leaves the mailbox usable behind it.

use crate::icons::I;
use crate::preview::FilePreview;
use crate::util;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use liham_engine::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub enum ComposeEvent {
    Closed,
    Minimized,
    Send(Box<Draft>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    To,
    Cc,
    Bcc,
}

pub struct Compose {
    engine: Arc<Engine>,
    accounts: Vec<Account>,
    /// Parts the form doesn't show: threading, draft id, account.
    draft: Draft,
    to: Entity<InputState>,
    cc: Entity<InputState>,
    bcc: Entity<InputState>,
    subject: Entity<InputState>,
    body: Entity<TextareaState>,
    copies: bool,
    /// Kept, so hovering a file again shows it at once.
    previews: HashMap<PathBuf, Entity<FilePreview>>,
    suggest: Option<(Field, Vec<Address>, usize)>,
    suggesting: Option<Task<()>>,
    error: Option<String>,
    saved: bool,
    saving: Option<Task<()>>,
    pub large: bool,
    pub minimized: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<ComposeEvent> for Compose {}

impl Compose {
    pub fn new(engine: Arc<Engine>, mut draft: Draft, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let accounts = engine.store().accounts().unwrap_or_default();
        if !accounts.iter().any(|a| a.id == draft.account_id) {
            draft.account_id = accounts.first().map_or(0, |a| a.id);
        }
        // A saved draft already holds its signature.
        let signature = accounts.iter().find(|a| a.id == draft.account_id).map(|a| a.config.signature.trim().to_string());
        if let Some(s) = signature.filter(|s| !s.is_empty() && draft.id.is_none() && !draft.body.contains(s.as_str())) {
            draft.body = format!("\n\n-- \n{s}{}", draft.body);
        }
        let line = |value: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            let value = value.to_string();
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder).default_value(value))
        };
        let to = line(&draft.to, "", window, cx);
        let cc = line(&draft.cc, "", window, cx);
        let bcc = line(&draft.bcc, "", window, cx);
        let subject = line(&draft.subject, "Subject", window, cx);
        let text = draft.body.clone();
        let body = cx.new(|cx| TextareaState::new(window, cx).placeholder("Write your message").default_value(text));

        let mut subs = vec![];
        for (field, input) in [(Field::To, &to), (Field::Cc, &cc), (Field::Bcc, &bcc)] {
            subs.push(cx.subscribe_in(input, window, move |this, input, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    this.complete(field, &input.read(cx).value(), cx);
                    this.changed(cx);
                }
                InputEvent::PressEnter { secondary: false, .. } => this.accept(window, cx),
                InputEvent::PressEnter { .. } => this.send(cx),
                InputEvent::Blur => {
                    // Give a click on a suggestion time to land first.
                    cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(150)).await;
                        let _ = this.update(cx, |this, cx| {
                            if this.suggest.as_ref().is_some_and(|s| s.0 == field) {
                                (this.suggest, this.suggesting) = (None, None);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
                _ => {}
            }));
        }
        subs.push(cx.subscribe(&subject, |this, _, e: &InputEvent, cx| match e {
            InputEvent::Change => this.changed(cx),
            InputEvent::PressEnter { secondary: true, .. } => this.send(cx),
            _ => {}
        }));
        subs.push(cx.subscribe(&body, |this, _, e: &InputEvent, cx| {
            if matches!(e, InputEvent::Change) {
                this.changed(cx);
            }
        }));
        if draft.to.is_empty() {
            to.update(cx, |s, cx| s.focus(window, cx));
        } else {
            body.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_cursor_position(component::input::Position::new(0, 0), window, cx);
            });
        }
        Compose {
            engine,
            accounts,
            copies: !draft.cc.is_empty() || !draft.bcc.is_empty(),
            saved: draft.id.is_some(),
            draft,
            to,
            cc,
            bcc,
            subject,
            body,
            previews: HashMap::new(),
            suggest: None,
            suggesting: None,
            error: None,
            saving: None,
            large: false,
            minimized: false,
            _subs: subs,
        }
    }

    fn input(&self, f: Field) -> &Entity<InputState> {
        match f {
            Field::To => &self.to,
            Field::Cc => &self.cc,
            Field::Bcc => &self.bcc,
        }
    }

    fn collect(&self, cx: &App) -> Draft {
        Draft {
            to: self.to.read(cx).value().to_string(),
            cc: self.cc.read(cx).value().to_string(),
            bcc: self.bcc.read(cx).value().to_string(),
            subject: self.subject.read(cx).value().to_string(),
            body: self.body.read(cx).value().to_string(),
            ..self.draft.clone()
        }
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        self.saved = false;
        self.error = None;
        self.saving = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(900)).await;
            let _ = this.update(cx, |this, cx| this.save(cx));
        }));
        cx.notify();
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        self.saving = None;
        let d = self.collect(cx);
        let result = if d.is_blank() {
            match self.draft.id.take() {
                Some(id) => self.engine.store().delete_draft(id),
                None => Ok(()),
            }
        } else {
            self.engine.store().save_draft(&d, engine::now()).map(|id| {
                self.draft.id = Some(id);
                self.saved = true;
            })
        };
        if let Err(e) = result {
            self.error = Some(format!("Couldn't save this draft: {e:#}"));
        }
        cx.notify();
    }

    pub fn draft_id(&self) -> Option<i64> {
        self.draft.id
    }

    fn toggle_minimized(&mut self, cx: &mut Context<Self>) {
        self.minimized = !self.minimized;
        if self.minimized {
            cx.emit(ComposeEvent::Minimized);
        }
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
        cx.emit(ComposeEvent::Closed);
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        self.saving = None;
        if let Some(id) = self.draft.id.take() {
            let _ = self.engine.store().delete_draft(id);
        }
        cx.emit(ComposeEvent::Closed);
    }

    pub fn send(&mut self, cx: &mut Context<Self>) {
        let d = self.collect(cx);
        for (name, list) in [("To", &d.to), ("Cc", &d.cc), ("Bcc", &d.bcc)] {
            if let Err(e) = send::parse_recipients(list) {
                self.error = Some(format!("{name}: {e}"));
                cx.notify();
                return;
            }
        }
        if [&d.to, &d.cc, &d.bcc].iter().all(|l| l.trim().is_empty()) {
            self.error = Some("Add at least one recipient.".into());
            cx.notify();
            return;
        }
        let forgot = d.attachments.is_empty()
            && ["attached", "attachment"].iter().any(|w| own_words(&d.body).to_lowercase().contains(w))
            && !self.error.as_deref().is_some_and(|e| e.starts_with("You mention"));
        if forgot {
            self.error = Some("You mention an attachment, but there is none. Press Send again to send it anyway.".into());
            cx.notify();
            return;
        }
        // Save first, so nothing is lost if building the mail fails.
        self.save(cx);
        cx.emit(ComposeEvent::Send(Box::new(Draft { id: self.draft.id, ..d })));
    }

    /// The main window reports back when a mail couldn't be queued.
    pub fn failed(&mut self, why: String, cx: &mut Context<Self>) {
        self.error = Some(why);
        self.minimized = false;
        cx.notify();
    }

    // ---- recipients -----------------------------------------------------

    fn complete(&mut self, field: Field, value: &str, cx: &mut Context<Self>) {
        let word = value.rsplit([',', ';']).next().unwrap_or("").trim();
        if word.chars().count() < 2 || word.contains('>') {
            self.suggesting = None;
            self.suggest = None;
            return cx.notify();
        }
        let (engine, word) = (self.engine.clone(), word.to_string());
        // Replacing the task drops the search for the previous letter.
        self.suggesting = Some(cx.spawn(async move |this, cx| {
            let list = cx
                .background_spawn(async move {
                    let mut list = engine.store().suggest(&word, 6).unwrap_or_default();
                    list.retain(|a| !a.email.eq_ignore_ascii_case(&word));
                    list
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.suggest = (!list.is_empty()).then_some((field, list, 0));
                cx.notify();
            });
        }));
    }

    fn accept(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((field, list, at)) = self.suggest.take() else { return };
        let Some(a) = list.get(at) else { return };
        let input = self.input(field).clone();
        let value = input.read(cx).value().to_string();
        let keep = value.rfind([',', ';']).map_or(0, |i| i + 1);
        // A name with a comma has to be quoted to stay one person.
        let full = if a.name.contains([',', ';']) { format!("\"{}\" <{}>", a.name.replace('"', ""), a.email) } else { a.full() };
        let next = format!("{}{}{full}, ", &value[..keep], if keep > 0 { " " } else { "" });
        input.update(cx, |s, cx| {
            s.set_value(next, window, cx);
            s.focus(window, cx);
        });
        (self.suggest, self.suggesting) = (None, None);
        self.changed(cx);
    }

    fn move_choice(&mut self, by: i32, cx: &mut Context<Self>) -> bool {
        let Some((_, list, at)) = &mut self.suggest else { return false };
        *at = (*at as i32 + by).rem_euclid(list.len() as i32) as usize;
        cx.notify();
        true
    }

    // ---- attachments ----------------------------------------------------

    fn attach(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        for p in paths {
            if p.is_file() && !self.draft.attachments.contains(&p) {
                self.draft.attachments.push(p);
            }
        }
        self.changed(cx);
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Attach".into()) });
        cx.spawn(async move |this, cx| {
            let picked = rx.await;
            let _ = this.update(cx, |this, cx| match picked {
                Ok(Ok(Some(paths))) => this.attach(paths, cx),
                Ok(Err(e)) => {
                    this.error = Some(format!("Couldn't open the file picker. You can drop files here instead. ({e})"));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    fn preview(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) -> Entity<FilePreview> {
        let preview = self.previews.entry(path.clone()).or_insert_with(|| cx.new(|cx| FilePreview::on_disk(path, cx))).clone();
        preview.update(cx, |p, cx| p.refresh(window.scale_factor(), cx));
        preview
    }

    // ---- drawing --------------------------------------------------------

    fn render_recipients(&self, field: Field, label: &'static str, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let suggestions = self.suggest.as_ref().filter(|s| s.0 == field);
        div()
            .relative()
            .child(
                h_flex()
                    .h(px(40.))
                    .px_4()
                    .gap_1()
                    .border_b_1()
                    .border_color(t.border)
                    .child(div().w(px(32.)).flex_none().text_size(px(13.)).text_color(t.muted_foreground).child(label))
                    .child(div().flex_1().min_w_0().child(Input::new(self.input(field)).appearance(false).aria_label(label)))
                    .when(field == Field::To && !self.copies, |d| {
                        d.child(Button::new("copies").ghost().xsmall().label("Cc Bcc").on_click(cx.listener(|this, _, window, cx| {
                            this.copies = true;
                            this.cc.update(cx, |s, cx| s.focus(window, cx));
                            cx.notify();
                        })))
                    }),
            )
            .when_some(suggestions, |d, (_, list, at)| {
                d.child(
                    deferred(
                        v_flex()
                            .absolute()
                            .top(px(38.))
                            .left(px(48.))
                            .w(px(360.))
                            .p_1()
                            .rounded(t.radius)
                            .bg(t.popover)
                            .border_1()
                            .border_color(t.border)
                            .shadow_md()
                            .occlude()
                            .children(list.iter().enumerate().map(|(i, a)| {
                                h_flex()
                                    .id(("suggestion", i))
                                    .gap_3()
                                    .px_2()
                                    .py_1()
                                    .rounded(px(5.))
                                    .when(i == *at, |d| d.bg(t.list_active))
                                    .hover(|s| s.bg(t.list_active))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |this, _, window, cx| {
                                            if let Some(s) = &mut this.suggest {
                                                s.2 = i;
                                            }
                                            this.accept(window, cx);
                                        }),
                                    )
                                    .child(crate::reader::avatar(a, 28., t.mode.is_dark()))
                                    .child(v_flex().min_w_0().child(div().truncate().text_size(px(13.)).child(a.label().to_string())).when(
                                        !a.name.is_empty(),
                                        |d| {
                                            d.child(
                                                div().truncate().text_size(px(12.)).text_color(t.muted_foreground).child(a.email.clone()),
                                            )
                                        },
                                    ))
                            })),
                    )
                    .with_priority(2),
                )
            })
            .into_any_element()
    }
}

/// The part someone typed, without the quoted mail below it.
fn own_words(body: &str) -> String {
    body.lines().take_while(|l| !l.starts_with('>') && !l.starts_with("---------- Forwarded")).collect::<Vec<_>>().join("\n")
}

impl Render for Compose {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let subject = self.subject.read(cx).value();
        let title = if subject.is_empty() { "New email".into() } else { subject };
        let from = self.accounts.iter().find(|a| a.id == self.draft.account_id).cloned();
        let accounts = self.accounts.clone();
        let this = cx.entity();
        let header = h_flex()
            .id("compose-title")
            .h(px(44.))
            .flex_none()
            .pl_4()
            .pr_2()
            .gap_1()
            .bg(t.sidebar)
            .border_b_1()
            .border_color(t.border)
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_minimized(cx);
            }))
            .child(div().flex_1().min_w_0().truncate().text_size(px(14.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(
                Button::new("compose-min")
                    .ghost()
                    .small()
                    .icon(Icon::new(if self.minimized { I::ChevronUp } else { I::Minus }))
                    .tooltip(if self.minimized { "Open" } else { "Minimize" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_minimized(cx);
                    })),
            )
            .child(
                Button::new("compose-size")
                    .ghost()
                    .small()
                    .icon(Icon::new(I::Maximize2))
                    .tooltip(if self.large { "Smaller" } else { "Larger" })
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.large = !this.large;
                        this.minimized = false;
                        cx.notify();
                    })),
            )
            .child(Button::new("compose-close").ghost().small().icon(Icon::new(I::X)).tooltip("Save and close").on_click(cx.listener(
                |this, _, _, cx| {
                    cx.stop_propagation();
                    this.close(cx);
                },
            )));
        let panel = v_flex()
            .size_full()
            .key_context("Compose")
            .capture_key_down(cx.listener(|this, e: &KeyDownEvent, window, cx| {
                let k = e.keystroke.key.as_str();
                let ctrl = e.keystroke.modifiers.secondary(cx);
                let used = match k {
                    "enter" if ctrl => {
                        this.send(cx);
                        true
                    }
                    "down" if this.suggest.is_some() => this.move_choice(1, cx),
                    "up" if this.suggest.is_some() => this.move_choice(-1, cx),
                    "tab" if this.suggest.is_some() => {
                        this.accept(window, cx);
                        true
                    }
                    "escape" if this.suggest.take().is_some() => {
                        cx.notify();
                        true
                    }
                    "escape" => {
                        this.close(cx);
                        true
                    }
                    _ => false,
                };
                if used {
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_drop(cx.listener(|this, files: &ExternalPaths, _, cx| this.attach(files.paths().to_vec(), cx)))
            .drag_over::<ExternalPaths>(|s, _, _, cx| s.bg(cx.theme().list_active))
            .child(header);
        if self.minimized {
            return panel;
        }
        panel
            .when(self.accounts.len() > 1, |d| {
                d.child(
                    h_flex()
                        .h(px(40.))
                        .px_4()
                        .gap_1()
                        .border_b_1()
                        .border_color(t.border)
                        .child(div().w(px(32.)).flex_none().text_size(px(13.)).text_color(t.muted_foreground).child("From"))
                        .child(
                            Button::new("from")
                                .ghost()
                                .small()
                                .label(from.map(|a| a.config.email).unwrap_or_default())
                                .dropdown_caret(true)
                                .dropdown_menu(move |menu, _, _| {
                                    accounts.iter().fold(menu, |menu, a| {
                                        let (id, this) = (a.id, this.clone());
                                        menu.item(PopupMenuItem::new(a.config.email.clone()).on_click(move |_, _, cx| {
                                            this.update(cx, |this, cx| {
                                                this.draft.account_id = id;
                                                this.changed(cx);
                                            })
                                        }))
                                    })
                                }),
                        ),
                )
            })
            .child(self.render_recipients(Field::To, "To", cx))
            .when(self.copies, |d| {
                d.child(self.render_recipients(Field::Cc, "Cc", cx)).child(self.render_recipients(Field::Bcc, "Bcc", cx))
            })
            .child(
                h_flex()
                    .h(px(40.))
                    .px(px(6.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(div().flex_1().child(Input::new(&self.subject).appearance(false).aria_label("Subject"))),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .px(px(6.))
                    .py_2()
                    .child(Textarea::new(&self.body).appearance(false).h_full().aria_label("Message")),
            )
            .when(!self.draft.attachments.is_empty(), |d| {
                d.child(h_flex().flex_wrap().gap_2().px_4().py_2().children(self.draft.attachments.iter().enumerate().map(|(i, p)| {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    let bytes = std::fs::metadata(p).map(|m| m.len() as usize).ok();
                    h_flex()
                        .gap_2()
                        .pl_3()
                        .pr_1()
                        .h(px(32.))
                        .rounded(t.radius)
                        .bg(t.muted)
                        .text_size(px(13.))
                        .child(
                            h_flex()
                                .id(("file", i))
                                .h_full()
                                .gap_2()
                                .child(Icon::new(I::Paperclip).size(px(14.)).text_color(t.muted_foreground))
                                .child(div().max_w(px(200.)).truncate().child(name))
                                .child(match bytes {
                                    Some(b) => div().text_color(t.muted_foreground).child(util::size(b)),
                                    None => div().text_color(t.danger).child("missing"),
                                })
                                .tooltip_show_delay(Duration::from_millis(250))
                                .tooltip({
                                    let (this, path) = (cx.entity(), p.clone());
                                    move |window, cx| this.update(cx, |this, cx| this.preview(path.clone(), window, cx)).into()
                                }),
                        )
                        .child(Button::new(("detach", i)).ghost().xsmall().icon(Icon::new(I::X)).tooltip("Remove").on_click(cx.listener(
                            move |this, _, _, cx| {
                                let path = this.draft.attachments.remove(i);
                                this.previews.remove(&path);
                                this.changed(cx);
                            },
                        )))
                })))
            })
            .when_some(self.error.clone(), |d, e| {
                d.child(
                    h_flex()
                        .gap_2()
                        .px_4()
                        .py_2()
                        .text_size(px(13.))
                        .text_color(t.danger)
                        .child(Icon::new(I::CircleAlert).size(px(15.)))
                        .child(div().flex_1().min_w_0().child(e)),
                )
            })
            .child(
                h_flex()
                    .flex_none()
                    .h(px(56.))
                    .px_4()
                    .gap_2()
                    .border_t_1()
                    .border_color(t.border)
                    .child(
                        Button::new("send")
                            .primary()
                            .icon(Icon::new(I::Send))
                            .label("Send")
                            .tooltip("Send (Ctrl+Enter)")
                            .disabled(self.accounts.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| this.send(cx))),
                    )
                    .child(
                        Button::new("attach")
                            .ghost()
                            .icon(Icon::new(I::Paperclip))
                            .tooltip("Attach files")
                            .on_click(cx.listener(|this, _, _, cx| this.pick(cx))),
                    )
                    .child(div().flex_1())
                    .child(div().text_size(px(12.)).text_color(t.muted_foreground).child(if self.saved {
                        "Draft saved on this computer"
                    } else {
                        ""
                    }))
                    .child(
                        Button::new("discard")
                            .ghost()
                            .icon(Icon::new(I::Trash))
                            .tooltip("Discard draft")
                            .on_click(cx.listener(|this, _, _, cx| this.discard(cx))),
                    ),
            )
    }
}
