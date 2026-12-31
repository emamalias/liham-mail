//! The open conversation.

use crate::icons::I;
use crate::mailview::{self, Handle, MailView};
use crate::preview::FilePreview;
use crate::{theme, util};
use futures::StreamExt;
use gpui_kit::base::TextSelection;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::skeleton::Skeleton;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use liham_engine::*;
use liham_render::{Link, Look, Output, Renderer, Rgb, Source};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

pub enum ReaderEvent {
    Compose(Draft),
    Say(String),
    Saved(std::path::PathBuf),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    Sender,
    All,
    Forward,
}

enum BodyState {
    Idle,
    Loading,
    Ready(Arc<Body>),
    Failed(String),
}

struct Entry {
    m: Message,
    open: bool,
    body: BodyState,
    images: bool,
    quotes: bool,
    details: bool,
    view: Option<Handle>,
}

pub struct Reader {
    engine: Arc<Engine>,
    renderer: Renderer,
    _renderer_events: Task<()>,
    pub thread: Option<i64>,
    prefer: MessageId,
    entries: Vec<Entry>,
    /// Of the files hovered in this conversation.
    previews: HashMap<(MessageId, usize), Entity<FilePreview>>,
    me: Vec<String>,
    scroll: ScrollHandle,
    next_page: u64,
}

impl EventEmitter<ReaderEvent> for Reader {}

fn rgb8(c: Hsla) -> Rgb {
    let c = c.to_rgb();
    let b = |v: f32| (v * 255.).round() as u8;
    Rgb(b(c.r), b(c.g), b(c.b))
}

impl Reader {
    pub fn new(engine: Arc<Engine>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (renderer, task) = Self::start_renderer(window, cx);
        Reader {
            engine,
            renderer,
            _renderer_events: task,
            thread: None,
            prefer: 0,
            entries: vec![],
            previews: HashMap::new(),
            me: vec![],
            scroll: ScrollHandle::new(),
            next_page: 1,
        }
    }

    fn start_renderer(window: &mut Window, cx: &mut Context<Self>) -> (Renderer, Task<()>) {
        let (renderer, mut events) = Renderer::start();
        let task = cx.spawn_in(window, async move |this, cx| {
            while let Some(e) = events.next().await {
                if this.update_in(cx, |this, window, cx| this.rendered(e, window, cx)).is_err() {
                    return;
                }
            }
        });
        (renderer, task)
    }

    fn rendered(&mut self, o: Output, window: &mut Window, cx: &mut Context<Self>) {
        let page = match &o {
            Output::Ready { page, .. }
            | Output::Tile { page, .. }
            | Output::Hover { page, .. }
            | Output::Selection { page, .. }
            | Output::Clicked { page, .. }
            | Output::Failed { page } => *page,
        };
        let Some(view) = self.entries.iter().filter_map(|e| e.view.clone()).find(|v| v.borrow().page == page) else { return };
        let (clicked, unused) = view.borrow_mut().receive(o);
        for image in unused {
            cx.drop_image(image, Some(window));
        }
        if let Some(link) = clicked {
            self.follow(link, window, cx);
        }
        cx.notify();
    }

    pub fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for e in std::mem::take(&mut self.entries) {
            Self::release(e.view, window, cx);
        }
        self.previews.clear();
        self.thread = None;
        cx.notify();
    }

    fn release(view: Option<Handle>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(v) = view {
            for image in v.borrow_mut().release() {
                cx.drop_image(image, Some(window));
            }
        }
    }

    pub fn open(&mut self, thread: i64, prefer: MessageId, me: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
        (self.thread, self.prefer, self.me) = (Some(thread), prefer, me);
        let list = self.engine.store().conversation(thread, prefer).unwrap_or_default();
        let last = list.len().saturating_sub(1);
        for (i, m) in list.into_iter().enumerate() {
            let open = i == last || !m.seen;
            self.entries.push(Self::entry(m, open));
        }
        self.scroll.set_offset(point(px(0.), px(0.)));
        for i in 0..self.entries.len() {
            if self.entries[i].open {
                self.load(i, window, cx);
            }
        }
        cx.notify();
    }

    fn entry(m: Message, open: bool) -> Entry {
        Entry { m, open, body: BodyState::Idle, images: false, quotes: false, details: false, view: None }
    }

    /// The store changed: pick up flags and new replies, leave the rest alone.
    /// Returns false when the conversation is gone from here.
    pub fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(thread) = self.thread else { return true };
        let list = self.engine.store().conversation(thread, self.prefer).unwrap_or_default();
        if list.is_empty() {
            self.close(window, cx);
            return false;
        }
        let mut old = std::mem::take(&mut self.entries);
        let mut fresh = vec![];
        for m in list {
            let same = |e: &Entry| e.m.id == m.id || (!m.rfc_id.is_empty() && e.m.rfc_id == m.rfc_id);
            match old.iter().position(same) {
                Some(i) => {
                    let mut e = old.remove(i);
                    e.m = m;
                    self.entries.push(e);
                }
                None => {
                    fresh.push(self.entries.len());
                    self.entries.push(Self::entry(m, true));
                }
            }
        }
        for e in old {
            Self::release(e.view, window, cx);
        }
        for i in fresh {
            self.load(i, window, cx);
        }
        cx.notify();
        true
    }

    fn load(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let e = &mut self.entries[i];
        if matches!(e.body, BodyState::Loading | BodyState::Ready(_)) {
            return;
        }
        e.body = BodyState::Loading;
        e.images = self.engine.store().trusts_sender(&e.m.from.email);
        let id = e.m.id;
        let body = self.engine.body(&e.m);
        cx.spawn_in(window, async move |this, cx| {
            let r = body.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(i) = this.entries.iter().position(|e| e.m.id == id) else { return };
                match r {
                    Ok(b) => {
                        this.entries[i].body = BodyState::Ready(Arc::new(b));
                        this.draw(i, window, cx);
                    }
                    Err(e) => this.entries[i].body = BodyState::Failed(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Hand the body to the renderer, replacing what was drawn before.
    fn draw(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        let e = &mut self.entries[i];
        let BodyState::Ready(body) = &e.body else { return };
        let fold_quotes = !e.quotes;
        let t = cx.theme();
        let designed = body.html.as_deref().is_some_and(util::is_designed);
        let look = if designed && t.mode.is_dark() {
            Look {
                text: Rgb(23, 33, 44),
                background: Rgb(255, 255, 255),
                link: Rgb(11, 95, 211),
                quote: Rgb(86, 99, 115),
                selection: Rgb(185, 213, 251),
                padding: 16,
                fold_quotes,
            }
        } else {
            Look {
                text: rgb8(t.foreground),
                background: rgb8(t.background),
                link: rgb8(t.link),
                quote: rgb8(t.muted_foreground),
                selection: rgb8(t.selection),
                padding: 0,
                fold_quotes,
            }
        };
        let html = body.html.clone().unwrap_or_else(|| util::text_to_html(&body.text));
        let fetch = (e.images && body.remote_images).then(|| {
            let engine = self.engine.clone();
            Arc::new(move |url, done| engine.image(url, done)) as liham_render::Fetch
        });
        let page = self.next_page;
        self.next_page += 1;
        let font = t.font_family.to_string();
        let source = Source { html, inline: body.inline.clone(), look, font, fetch };
        let old = e.view.replace(MailView::new(page, source, self.renderer.clone()));
        Self::release(old, window, cx);
        // A message that ties up the renderer is shown as text, and later mail
        // gets a fresh one.
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(8)).await;
            let _ = this.update_in(cx, |this, window, cx| {
                let stuck = this.entries.iter().filter_map(|e| e.view.clone()).find(|v| v.borrow().page == page && v.borrow().waiting());
                if let Some(v) = stuck {
                    v.borrow_mut().failed = true;
                    (this.renderer, this._renderer_events) = Self::start_renderer(window, cx);
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Colours changed.
    pub fn redraw(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for i in 0..self.entries.len() {
            if self.entries[i].view.is_some() {
                self.draw(i, window, cx);
            }
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        self.entries.iter().filter_map(|e| e.view.as_ref()).find_map(|v| v.borrow().selection.clone())
    }

    pub fn deselect(&self) {
        for v in self.entries.iter().filter_map(|e| e.view.as_ref()) {
            v.borrow_mut().deselect();
        }
    }

    pub fn scroll_by(&self, pages: f32, cx: &mut Context<Self>) {
        let h = self.scroll.bounds().size.height;
        let y = (self.scroll.offset().y - h * (pages * 0.85)).clamp(-self.scroll.max_offset().y, px(0.));
        self.scroll.set_offset(point(px(0.), y));
        cx.notify();
    }

    fn follow(&mut self, link: Link, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(rest) = link.href.strip_prefix("mailto:") {
            let to = rest.split('?').next().unwrap_or("").to_string();
            let account_id = self.entries.first().map_or(0, |e| e.m.account_id);
            cx.emit(ReaderEvent::Compose(Draft { account_id, to, ..Default::default() }));
            return;
        }
        if !["http://", "https://", "tel:"].iter().any(|s| link.href.to_lowercase().starts_with(s)) {
            return;
        }
        let url = sanitize::strip_tracking(&link.href);
        if !sanitize::is_deceptive(&link.text, &link.href) {
            cx.open_url(&url);
            return;
        }
        let host = url.split("://").nth(1).unwrap_or(&url).split('/').next().unwrap_or("").to_string();
        let shown = link.text.clone();
        window.open_alert_dialog(cx, move |d, _, _| {
            let url = url.clone();
            d.title("This link goes somewhere else")
                .description(format!(
                    "The text says {shown}, but the link opens {host}. Messages that hide where a link goes are often trying to steal a password."
                ))
                .button_props(DialogButtonProps::default().ok_text("Open anyway").cancel_text("Stay here").show_cancel(true))
                .on_ok(move |_, _, cx| {
                    cx.open_url(&url);
                    true
                })
        });
    }

    /// A reply to the newest message.
    pub fn reply(&self, kind: Reply) -> Option<Draft> {
        let e = self.entries.last()?;
        let m = &e.m;
        let mine = |a: &Address| self.me.iter().any(|x| x.eq_ignore_ascii_case(&a.email));
        let text = match &e.body {
            BodyState::Ready(b) => mime::plain_text(b),
            _ => m.snippet.clone(),
        };
        let join = |l: Vec<&Address>| l.iter().map(|a| a.full()).collect::<Vec<_>>().join(", ");
        let mut d = Draft { account_id: m.account_id, ..Default::default() };
        if kind == Reply::Forward {
            d.subject = util::prefixed("Fwd:", &m.subject);
            d.body = format!(
                "\n\n---------- Forwarded message ----------\nFrom: {}\nDate: {}\nSubject: {}\nTo: {}\n\n{}",
                m.from.full(),
                util::long_date(m.date),
                m.subject,
                join(m.to.iter().collect()),
                text
            );
            return Some(d);
        }
        d.subject = util::prefixed("Re:", &m.subject);
        d.body = util::quote_reply(m, &text);
        d.in_reply_to = (!m.rfc_id.is_empty()).then(|| m.rfc_id.clone());
        d.references = m.references.iter().cloned().chain(d.in_reply_to.clone()).collect();
        // Replying to your own mail continues with the people you wrote to.
        let to: Vec<&Address> = if mine(&m.from) {
            m.to.iter().collect()
        } else if m.reply_to.is_empty() {
            vec![&m.from]
        } else {
            m.reply_to.iter().collect()
        };
        if kind == Reply::All {
            let others = m.to.iter().chain(&m.cc).filter(|a| !mine(a) && !to.iter().any(|t| t.email.eq_ignore_ascii_case(&a.email)));
            d.cc = join(others.collect());
        }
        d.to = join(to);
        Some(d)
    }

    /// Files on the newest message, for forwarding.
    pub fn attachments(&self) -> Vec<(MessageId, Attachment)> {
        let Some(e) = self.entries.last() else { return vec![] };
        match &e.body {
            BodyState::Ready(b) => b.attachments.iter().map(|a| (e.m.id, a.clone())).collect(),
            _ => vec![],
        }
    }

    /// Whether the newest message went to anyone besides us.
    pub fn has_others(&self) -> bool {
        self.entries.last().is_some_and(|e| {
            // Continuing our own mail already goes to everyone in To.
            if self.me.iter().any(|x| x.eq_ignore_ascii_case(&e.m.from.email)) {
                return !e.m.cc.is_empty();
            }
            e.m.to.iter().chain(&e.m.cc).any(|a| !self.me.iter().any(|x| x.eq_ignore_ascii_case(&a.email)))
        })
    }

    fn save(&mut self, id: MessageId, a: Attachment, cx: &mut Context<Self>) {
        let home = std::env::home_dir();
        let Some(dir) = home.clone().map(|h| h.join("Downloads")).filter(|d| d.is_dir()).or(home) else { return };
        let saving = self.engine.save_attachment(id, &a, dir);
        cx.spawn(async move |this, cx| {
            let r = saving.await;
            let _ = this.update(cx, |_, cx| match r {
                Ok(path) => cx.emit(ReaderEvent::Saved(path)),
                Err(e) => cx.emit(ReaderEvent::Say(format!("Couldn't save {}: {e:#}", a.name))),
            });
        })
        .detach();
    }

    fn render_entry(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.entries[i];
        let t = cx.theme().clone();
        let id = e.m.id as u64;
        let mine = self.me.iter().any(|x| x.eq_ignore_ascii_case(&e.m.from.email));
        let who = if mine { "You".to_string() } else { e.m.from.label().to_string() };
        let to = util::people(&e.m.to.iter().chain(&e.m.cc).cloned().collect::<Vec<_>>(), &self.me);
        let roomy = window.viewport_size().width > px(1080.);
        let date = if e.open && roomy { util::long_date(e.m.date) } else { util::short_date(e.m.date, chrono::Local::now()) };
        let head = h_flex()
            .id(("head", id))
            .w_full()
            .gap_3()
            .items_center()
            .py_3()
            .when(self.entries.len() > 1, |d| d.cursor_pointer())
            .on_click(cx.listener(move |this, _, window, cx| {
                // A lone message has nothing to fold away, and selecting text isn't a click.
                if this.entries.len() > 1 && !TextSelection::has_selection(window, cx) {
                    this.entries[i].open = !this.entries[i].open;
                    if this.entries[i].open {
                        this.load(i, window, cx);
                    }
                    cx.notify();
                }
            }))
            .child(avatar(&e.m.from, 36., t.mode.is_dark()))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(util::text("who", who)),
                            )
                            .when(e.open && !mine && !e.m.from.name.is_empty(), |d| {
                                d.child(
                                    div()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(13.))
                                        .text_color(t.muted_foreground)
                                        .child(util::text("email", e.m.from.email.clone())),
                                )
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.))
                            .text_color(t.muted_foreground)
                            .map(|d| if e.open { d.child(util::text("to", format!("To {to}"))) } else { d.child(e.m.snippet.clone()) }),
                    ),
            )
            .child(div().flex_none().text_size(px(13.)).text_color(t.muted_foreground).child(date))
            .when(e.open, |d| {
                d.child(
                    Button::new(("details", id))
                        .ghost()
                        .small()
                        .icon(Icon::new(if e.details { I::ChevronUp } else { I::ChevronDown }))
                        .tooltip("Message details")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            this.entries[i].details = !this.entries[i].details;
                            cx.notify();
                        })),
                )
            });
        v_flex()
            .w_full()
            .when(i > 0, |d| d.border_t_1().border_color(t.border))
            .child(head)
            .when(e.open, |d| d.child(self.render_body(i, window, cx)))
            .into_any_element()
    }

    fn render_details(&self, m: &Message, cx: &App) -> AnyElement {
        let t = cx.theme();
        let row = |k: &'static str, v: String| {
            h_flex()
                .items_start()
                .gap_3()
                .child(div().w(px(64.)).flex_none().text_color(t.muted_foreground).child(k))
                .child(div().flex_1().min_w_0().child(util::text(k, v)))
        };
        let all = |l: &[Address]| l.iter().map(|a| a.full()).collect::<Vec<_>>().join(", ");
        v_flex()
            .id(("detail-rows", m.id as u64))
            .gap_1()
            .p_3()
            .rounded(t.radius)
            .bg(t.muted)
            .text_size(px(13.))
            .child(row("From", m.from.full()))
            .child(row("To", all(&m.to)))
            .when(!m.cc.is_empty(), |d| d.child(row("Cc", all(&m.cc))))
            .when(!m.reply_to.is_empty(), |d| d.child(row("Reply to", all(&m.reply_to))))
            .child(row("Date", util::long_date(m.date)))
            .child(row("Size", util::size(m.size as usize)))
            .into_any_element()
    }

    fn render_body(&self, i: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let e = &self.entries[i];
        let t = cx.theme().clone();
        let id = e.m.id;
        let muted = t.muted_foreground;
        let out = v_flex().w_full().pb_6().gap_4().when(e.details, |d| d.child(self.render_details(&e.m, cx)));
        let body = match &e.body {
            BodyState::Ready(b) => b.clone(),
            BodyState::Failed(why) => {
                return out
                    .child(
                        v_flex()
                            .gap_3()
                            .items_start()
                            .child(div().text_size(px(14.)).child("This message couldn't be loaded."))
                            .child(div().text_size(px(13.)).text_color(muted).child(why.clone()))
                            .child(Button::new("retry").outline().small().label("Try again").on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.load(i, window, cx);
                                    cx.notify();
                                },
                            ))),
                    )
                    .into_any_element();
            }
            _ => return out.child(skeleton()).into_any_element(),
        };
        let Some(view) = e.view.clone() else { return out.child(skeleton()).into_any_element() };
        let (ready, failed) = (view.borrow().ready(), view.borrow().failed);
        let has_quote = match &body.html {
            Some(h) => util::has_quote(h),
            None => util::has_quote(&util::text_to_html(&body.text)),
        };
        let sender = e.m.from.email.clone();
        let paper = t.mode.is_dark() && body.html.as_deref().is_some_and(util::is_designed);
        out.when(body.remote_images && !e.images, |d| {
            d.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .pl_3()
                    .pr_1()
                    .py_1()
                    .rounded(t.radius)
                    .bg(t.muted)
                    .text_size(px(13.))
                    .child(Icon::new(I::ImageOff).size(px(16.)).text_color(muted))
                    .child(div().flex_1().min_w_0().child("Images are blocked, so the sender can't see that you opened this."))
                    .child(Button::new("images").ghost().small().label("Show images").on_click(cx.listener(move |this, _, window, cx| {
                        this.entries[i].images = true;
                        this.draw(i, window, cx);
                    })))
                    .child(
                        Button::new("trust").ghost().small().label("Always show").tooltip("Always show images from this sender").on_click(
                            cx.listener(move |this, _, window, cx| {
                                let _ = this.engine.store().trust_sender(&sender);
                                this.entries[i].images = true;
                                this.draw(i, window, cx);
                            }),
                        ),
                    ),
            )
        })
        .child(if failed {
            div().w_full().text_size(px(15.)).child(util::text(("plain", id as u64), mime::plain_text(&body))).into_any_element()
        } else {
            div()
                .w_full()
                .when(paper, |d| d.bg(white()).rounded(t.radius).overflow_hidden())
                .child(mailview::element(&view, window).context_menu({
                    let view = view.clone();
                    move |menu, _, _| {
                        let v = view.borrow();
                        // Taken now: the click on the menu drops the selection.
                        let item = |label: &'static str, text: Option<String>| {
                            PopupMenuItem::new(label).disabled(text.is_none()).on_click(move |_, _, cx| {
                                if let Some(text) = text.clone() {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text));
                                }
                            })
                        };
                        let menu = menu.item(item("Copy", v.selection.clone()));
                        match &v.link {
                            Some(link) => menu.item(item("Copy link address", Some(link.href.clone()))),
                            None => menu,
                        }
                    }
                }))
                .when(!ready, |d| d.child(skeleton()))
                .into_any_element()
        })
        .when(has_quote && !failed, |d| {
            d.child(
                h_flex().child(
                    Button::new(("quotes", id as u64))
                        .outline()
                        .xsmall()
                        .icon(Icon::new(I::Ellipsis))
                        .tooltip(if e.quotes { "Hide quoted text" } else { "Show quoted text" })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.entries[i].quotes = !this.entries[i].quotes;
                            this.draw(i, window, cx);
                        })),
                ),
            )
        })
        .when(!body.attachments.is_empty(), |d| {
            let files: Vec<_> = body.attachments.iter().map(|a| self.render_file(id, a, cx)).collect();
            d.child(h_flex().flex_wrap().gap_2().children(files))
        })
        .into_any_element()
    }

    fn preview(&mut self, id: MessageId, a: &Attachment, window: &Window, cx: &mut Context<Self>) -> Entity<FilePreview> {
        let engine = self.engine.clone();
        let new = || cx.new(|cx| FilePreview::in_mail(engine, id, a.clone(), cx));
        let preview = self.previews.entry((id, a.index)).or_insert_with(new).clone();
        preview.update(cx, |p, cx| p.refresh(window.scale_factor(), cx));
        preview
    }

    fn render_file(&self, id: MessageId, a: &Attachment, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let file = a.clone();
        let icon = if a.mime.starts_with("image/") {
            I::Image
        } else if a.mime.contains("pdf") || a.mime.starts_with("text/") {
            I::FileText
        } else {
            I::File
        };
        h_flex()
            .id(SharedString::from(format!("file-{id}-{}", a.index)))
            .role(gpui_kit::Role::Button)
            .aria_label(format!("Save {}", a.name))
            .gap_3()
            .px_3()
            .h(px(48.))
            .max_w(px(300.))
            .rounded(t.radius)
            .border_1()
            .border_color(t.border)
            .cursor_pointer()
            .hover(|s| s.bg(t.list_hover))
            .on_click(cx.listener(move |this, _, _, cx| this.save(id, file.clone(), cx)))
            .tooltip_show_delay(Duration::from_millis(250))
            .tooltip({
                let (this, file) = (cx.entity(), a.clone());
                move |window, cx| this.update(cx, |this, cx| this.preview(id, &file, window, cx)).into()
            })
            .child(Icon::new(icon).size(px(18.)).text_color(t.muted_foreground))
            .child(
                v_flex()
                    .min_w_0()
                    .child(div().truncate().text_size(px(13.)).font_weight(FontWeight::MEDIUM).child(a.name.clone()))
                    .child(div().text_size(px(12.)).text_color(t.muted_foreground).child(util::size(a.size))),
            )
            .child(Icon::new(I::Download).size(px(15.)).text_color(t.muted_foreground))
            .test_support()
            .into_any_element()
    }
}

pub fn avatar(a: &Address, size: f32, dark: bool) -> impl IntoElement {
    let (bg, fg) = theme::avatar(&a.email, dark);
    div()
        .flex_none()
        .size(px(size))
        .rounded_full()
        .bg(bg)
        .text_color(fg)
        .flex()
        .items_center()
        .justify_center()
        .text_size(px((size * 0.37).round()))
        .font_weight(FontWeight::SEMIBOLD)
        .child(util::initials(a))
}

fn skeleton() -> impl IntoElement {
    v_flex()
        .gap_3()
        .w_full()
        .child(Skeleton::new().h(px(14.)).w(relative(0.85)))
        .child(Skeleton::new().h(px(14.)).w(relative(0.92)))
        .child(Skeleton::new().h(px(14.)).w(relative(0.6)))
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let subject = self.entries.first().map(|e| e.m.subject.clone()).unwrap_or_default();
        let link = self.entries.iter().filter_map(|e| e.view.as_ref()).find_map(|v| v.borrow().link.clone());
        let entries: Vec<_> = (0..self.entries.len()).map(|i| self.render_entry(i, window, cx)).collect();
        div()
            .size_full()
            .relative()
            .child(
                div().id("reader").size_full().overflow_y_scroll().track_scroll(&self.scroll).child(
                    v_flex()
                        .w_full()
                        .px_8()
                        .pt_5()
                        .pb_8()
                        .child(
                            div()
                                .pb_2()
                                .text_size(px(21.))
                                .line_height(px(28.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(util::text("subject", if subject.is_empty() { "(No subject)".to_string() } else { subject })),
                        )
                        .children(entries),
                ),
            )
            .vertical_scrollbar(&self.scroll)
            // Where a link really leads, before it is clicked.
            .when_some(link, |d, l| {
                d.child(
                    div()
                        .absolute()
                        .left_2()
                        .bottom_2()
                        .max_w(relative(0.8))
                        .truncate()
                        .px_2()
                        .py_1()
                        .rounded(px(5.))
                        .bg(t.popover)
                        .border_1()
                        .border_color(t.border)
                        .text_size(px(12.))
                        .text_color(t.muted_foreground)
                        .child(sanitize::strip_tracking(&l.href)),
                )
            })
    }
}
