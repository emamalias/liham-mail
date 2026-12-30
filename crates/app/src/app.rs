//! The main window: folders, the conversation list and the reading pane.

use crate::compose::{Compose, ComposeEvent};
use crate::icons::I;
use crate::reader::{Reader, ReaderEvent, Reply, avatar};
use crate::setup::{Setup, SetupEvent};
use crate::theme::{self, Appearance};
use crate::{autostart, session, sound, util};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem};
use gpui_kit::component::resizable::{h_resizable, resizable_panel};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, TitleBar, VirtualListScrollHandle, WindowExt as _, h_flex,
    v_flex, v_virtual_list,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use liham_engine::{Role, View, *};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

actions!(
    liham,
    [
        Next,
        Previous,
        OpenCurrent,
        ToggleSelect,
        Archive,
        Trash,
        Junk,
        ToggleRead,
        ToggleStar,
        AnswerSender,
        AnswerAll,
        ForwardMail,
        NewMail,
        FocusSearch,
        Undo,
        Back,
        CopyText,
        PageDown,
        PageUp,
        Refresh,
        GoInbox,
        GoStarred,
        GoSent,
        GoDrafts,
        OpenSettings,
        SelectAll,
        Quit
    ]
);

pub fn bind_keys(cx: &mut App) {
    let main = Some("Mailbox");
    cx.bind_keys([
        KeyBinding::new("j", Next, main),
        KeyBinding::new("down", Next, main),
        KeyBinding::new("k", Previous, main),
        KeyBinding::new("up", Previous, main),
        KeyBinding::new("enter", OpenCurrent, main),
        KeyBinding::new("o", OpenCurrent, main),
        KeyBinding::new("x", ToggleSelect, main),
        KeyBinding::new("e", Archive, main),
        KeyBinding::new("#", Trash, main),
        KeyBinding::new("shift-3", Trash, main),
        KeyBinding::new("delete", Trash, main),
        KeyBinding::new("!", Junk, main),
        KeyBinding::new("shift-1", Junk, main),
        KeyBinding::new("u", ToggleRead, main),
        KeyBinding::new("s", ToggleStar, main),
        KeyBinding::new("r", AnswerSender, main),
        KeyBinding::new("a", AnswerAll, main),
        KeyBinding::new("f", ForwardMail, main),
        KeyBinding::new("c", NewMail, main),
        KeyBinding::new("/", FocusSearch, main),
        KeyBinding::new("z", Undo, main),
        KeyBinding::new("escape", Back, main),
        KeyBinding::new("escape", Back, Some("Page")),
        KeyBinding::new("space", PageDown, main),
        KeyBinding::new("pagedown", PageDown, main),
        KeyBinding::new("shift-space", PageUp, main),
        KeyBinding::new("pageup", PageUp, main),
        KeyBinding::new("g i", GoInbox, main),
        KeyBinding::new("g s", GoStarred, main),
        KeyBinding::new("g t", GoSent, main),
        KeyBinding::new("g d", GoDrafts, main),
        KeyBinding::new("ctrl-c", CopyText, main),
        KeyBinding::new("ctrl-a", SelectAll, main),
        KeyBinding::new("ctrl-z", Undo, main),
        KeyBinding::new("ctrl-n", NewMail, Some("Liham")),
        KeyBinding::new("ctrl-k", FocusSearch, Some("Liham")),
        KeyBinding::new("ctrl-f", FocusSearch, Some("Liham")),
        KeyBinding::new("ctrl-r", Refresh, Some("Liham")),
        KeyBinding::new("ctrl-,", OpenSettings, Some("Liham")),
        KeyBinding::new("ctrl-q", Quit, None),
    ]);
}

const SHORTCUTS: [(&str, &str); 16] = [
    ("Next, previous", "J  K"),
    ("Select conversation", "X"),
    ("Archive", "E"),
    ("Delete", "#"),
    ("Report spam", "!"),
    ("Mark read or unread", "U"),
    ("Star", "S"),
    ("Reply", "R"),
    ("Reply all", "A"),
    ("Forward", "F"),
    ("New email", "C"),
    ("Send", "Ctrl Enter"),
    ("Search", "/"),
    ("Undo", "Z"),
    ("Scroll message", "Space"),
    ("Go to inbox, starred, sent, drafts", "G then I S T D"),
];

enum Item {
    Heading(String),
    Row(usize),
    /// A draft kept on this computer.
    Draft(usize),
}

struct Toast {
    id: u64,
    text: String,
    undo: Option<Undoable>,
    folder: Option<std::path::PathBuf>,
}

/// An email on its way out, with a moment to take it back.
struct Outgoing {
    id: i64,
    /// Shares its numbers with the toasts, so Undo knows which came last.
    seq: u64,
    subject: String,
    /// Unix seconds.
    due: f64,
    delay: f64,
    sent: Option<Instant>,
}

impl Outgoing {
    fn left(&self) -> f64 {
        if self.sent.is_some() { 0. } else { (self.due - unix()).clamp(0., self.delay) }
    }
}

fn unix() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0., |d| d.as_secs_f64())
}

#[derive(Clone)]
enum Undoable {
    Changes(Vec<i64>),
}

enum Screen {
    Mailbox,
    Settings,
    Setup(Entity<Setup>),
}

pub struct Mail {
    engine: Arc<Engine>,
    accounts: Vec<Account>,
    status: HashMap<AccountId, Status>,
    folders: Vec<Folder>,
    screen: Screen,
    view: View,
    unread_only: bool,
    rows: Vec<Row>,
    drafts: Vec<(Draft, i64)>,
    unsent: Vec<(i64, Draft, String)>,
    items: Vec<Item>,
    sizes: Rc<Vec<Size<Pixels>>>,
    limit: usize,
    loaded: bool,
    loading: Option<Task<()>>,
    /// Set while a load runs, so a burst of changes means one more load.
    stale: bool,
    list: VirtualListScrollHandle,
    /// Thread the keyboard is on; it is also the one being read.
    current: Option<i64>,
    selected: HashSet<i64>,
    collapsed: HashSet<AccountId>,
    reader: Entity<Reader>,
    compose: Option<(Entity<Compose>, Subscription)>,
    search: Entity<InputState>,
    search_delay: Option<Task<()>>,
    /// Where to return to when a search is cleared.
    before_search: View,
    signature: Option<(AccountId, Entity<InputState>, Entity<TextareaState>)>,
    toast: Option<Toast>,
    next_toast: u64,
    outgoing: Vec<Outgoing>,
    ticking: bool,
    appearance: Appearance,
    notify: bool,
    sound: bool,
    background: bool,
    send_delay: i64,
    focus: FocusHandle,
    closing: bool,
    _subs: Vec<Subscription>,
}

const ROW: f32 = 82.;
const HEADING: f32 = 34.;

impl Mail {
    pub fn new(engine: Arc<Engine>, status: HashMap<AccountId, Status>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = engine.store();
        let appearance = Appearance::parse(store.setting("appearance"));
        let notify = store.setting("notify").as_deref() != Some("off");
        let sound = store.setting("sound").as_deref() != Some("off");
        let background = store.setting("background").as_deref() == Some("on");
        let send_delay = store.setting("send_delay").and_then(|s| s.parse().ok()).unwrap_or(10);
        theme::apply(appearance, Some(window), cx);

        let accounts = store.accounts().unwrap_or_default();
        let reader = cx.new(|cx| Reader::new(engine.clone(), window, cx));
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search mail"));
        let focus = cx.focus_handle();
        let subs = vec![
            cx.subscribe_in(&reader, window, |this, _, e: &ReaderEvent, window, cx| match e {
                ReaderEvent::Compose(d) => this.write(d.clone(), window, cx),
                ReaderEvent::Say(s) => this.say(s.clone(), None, cx),
                ReaderEvent::Saved(p) => {
                    let name = p.file_name().unwrap_or_default().to_string_lossy().to_string();
                    this.say(format!("Saved {name}"), None, cx);
                    if let Some(t) = &mut this.toast {
                        t.folder = Some(p.clone());
                    }
                }
            }),
            cx.subscribe_in(&search, window, |this, input, e: &InputEvent, window, cx| match e {
                InputEvent::Change => {
                    let text = input.read(cx).value().trim().to_string();
                    this.search_delay = Some(cx.spawn_in(window, async move |this, cx| {
                        cx.background_executor().timer(Duration::from_millis(120)).await;
                        let _ = this.update_in(cx, |this, window, cx| this.run_search(text, window, cx));
                    }));
                }
                InputEvent::PressEnter { .. } => {
                    this.focus.focus(window, cx);
                    if this.current.is_none() {
                        this.step(1, window, cx);
                    }
                }
                _ => {}
            }),
            cx.observe_window_appearance(window, |this, window, cx| {
                if this.appearance == Appearance::System {
                    this.recolor(window, cx);
                }
            }),
        ];
        let handle = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| handle.update(cx, |this, cx| this.may_close(window, cx)).unwrap_or(true));
        focus.focus(window, cx);
        let mut this = Mail {
            screen: Screen::Mailbox,
            accounts,
            status,
            folders: vec![],
            view: View::Role(Role::Inbox, None),
            unread_only: false,
            rows: vec![],
            drafts: vec![],
            unsent: vec![],
            items: vec![],
            sizes: Rc::new(vec![]),
            limit: 400,
            loaded: false,
            loading: None,
            stale: false,
            list: VirtualListScrollHandle::new(),
            current: None,
            selected: HashSet::new(),
            collapsed: HashSet::new(),
            reader,
            compose: None,
            search,
            search_delay: None,
            before_search: View::Role(Role::Inbox, None),
            signature: None,
            toast: None,
            next_toast: 1,
            outgoing: vec![],
            ticking: false,
            appearance,
            notify,
            sound,
            background,
            send_delay,
            focus,
            closing: false,
            engine,
            _subs: subs,
        };
        if this.accounts.is_empty() {
            this.add_account(None, window, cx);
        }
        if let Some(id) = this.engine.store().setting("reopen").and_then(|s| s.parse().ok()) {
            let _ = this.engine.store().set_setting("reopen", "");
            let draft = this.engine.store().drafts().unwrap_or_default().into_iter().find(|d| d.0.id == Some(id));
            if let Some((draft, _)) = draft {
                this.write(draft, window, cx);
            }
        }
        this.reload(cx);
        this
    }

    // ---- data -----------------------------------------------------------

    pub fn handle(&mut self, batch: Vec<Event>, window: &mut Window, cx: &mut Context<Self>) {
        let mut changed = false;
        for e in batch {
            match e {
                Event::Changed => changed = true,
                Event::Status(id, s) => {
                    self.status.insert(id, s);
                }
                Event::NewMail { .. } => changed = true,
                Event::Sent(id) => {
                    if let Some(o) = self.outgoing.iter_mut().find(|o| o.id == id) {
                        o.sent = Some(Instant::now());
                    } else if self.toast.is_none() {
                        self.say("Sent".into(), None, cx);
                    }
                }
                Event::SendFailed { outbox, reason } => {
                    self.outgoing.retain(|o| o.id != outbox);
                    self.say(format!("Your email wasn't sent. {reason}"), None, cx)
                }
                Event::Problem(s) => self.say(s, None, cx),
            }
        }
        if changed {
            self.reload(cx);
            self.reader.update(cx, |r, cx| r.refresh(window, cx));
        }
        cx.notify();
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        if self.loading.is_some() {
            self.stale = true;
            return;
        }
        let (engine, view, unread, limit) = (self.engine.clone(), self.view.clone(), self.unread_only, self.limit);
        self.loading = Some(cx.spawn(async move |this, cx| {
            let asked = (view.clone(), unread);
            let data = cx
                .background_spawn(async move {
                    let s = engine.store();
                    anyhow::Ok((s.rows(&view, unread, limit)?, s.folders()?, s.drafts()?, s.outbox()?, s.accounts()?))
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.loading = None;
                match data {
                    Ok((rows, folders, drafts, outbox, accounts)) => {
                        this.folders = folders;
                        this.accounts = accounts;
                        this.drafts = drafts;
                        this.unsent = outbox.into_iter().filter_map(|(id, d, e)| Some((id, d, e?))).collect();
                        if asked == (this.view.clone(), this.unread_only) {
                            this.rows = rows;
                            this.loaded = true;
                            this.arrange();
                        } else {
                            this.stale = true;
                        }
                    }
                    Err(e) => this.say(format!("Couldn't read your mail: {e:#}"), None, cx),
                }
                if std::mem::take(&mut this.stale) {
                    this.reload(cx);
                }
                cx.notify();
            });
        }));
    }

    /// Rows plus the date headings between them.
    fn arrange(&mut self) {
        self.items.clear();
        let now = chrono::Local::now();
        if let View::Role(Role::Drafts, account) = &self.view {
            self.items.extend(
                self.drafts.iter().enumerate().filter(|(_, d)| account.is_none_or(|a| a == d.0.account_id)).map(|(i, _)| Item::Draft(i)),
            );
            if !self.items.is_empty() {
                self.items.insert(0, Item::Heading("On this computer".into()));
            }
        }
        let mut last = String::new();
        for (i, r) in self.rows.iter().enumerate() {
            let g = util::group(r.date, now);
            if g != last {
                self.items.push(Item::Heading(g.clone()));
                last = g;
            }
            self.items.push(Item::Row(i));
        }
        self.sizes =
            Rc::new(self.items.iter().map(|i| size(px(100.), px(if matches!(i, Item::Heading(_)) { HEADING } else { ROW }))).collect());
        let threads: HashSet<i64> = self.rows.iter().map(|r| r.thread_id).collect();
        self.selected.retain(|t| threads.contains(t));
    }

    fn me(&self) -> Vec<String> {
        self.accounts.iter().map(|a| a.config.email.clone()).collect()
    }

    fn unread(&self, role: Role, account: Option<AccountId>) -> i64 {
        self.folders.iter().filter(|f| f.role == role && account.is_none_or(|a| a == f.account_id)).map(|f| f.unread).sum()
    }

    // ---- moving around --------------------------------------------------

    fn show(&mut self, view: View, window: &mut Window, cx: &mut Context<Self>) {
        self.screen = Screen::Mailbox;
        self.focus.focus(window, cx);
        if self.view == view {
            return cx.notify();
        }
        if !matches!(view, View::Search(_)) {
            self.before_search = view.clone();
            if matches!(self.view, View::Search(_)) {
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
            }
        }
        self.view = view;
        self.reset(window, cx);
    }

    fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.limit = 400;
        self.loaded = false;
        self.rows.clear();
        self.items.clear();
        self.sizes = Rc::new(vec![]);
        self.selected.clear();
        self.current = None;
        self.list.scroll_to_item(0, ScrollStrategy::Top);
        self.reader.update(cx, |r, cx| r.close(window, cx));
        self.reload(cx);
        cx.notify();
    }

    fn run_search(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        let next = if text.is_empty() { self.before_search.clone() } else { View::Search(text) };
        if next != self.view {
            self.screen = Screen::Mailbox;
            self.view = next;
            self.reset(window, cx);
        }
    }

    fn open(&mut self, thread: i64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.rows.iter().find(|r| r.thread_id == thread).cloned() else { return };
        self.focus.focus(window, cx);
        self.selected.clear();
        self.current = Some(thread);
        let me = self.me();
        self.reader.update(cx, |reader, cx| {
            if reader.thread != Some(thread) {
                reader.open(thread, r.message_id, me, window, cx);
            }
        });
        if r.unread {
            self.mark(vec![thread], Op::Seen(true), cx);
        }
        cx.notify();
    }

    /// A notification was clicked: come forward with that email open.
    pub fn open_notified(&mut self, id: MessageId, window: &mut Window, cx: &mut Context<Self>) {
        window.activate_window();
        let Some(m) = self.engine.store().message(id).ok().flatten() else {
            return self.say("That email isn't in your inbox anymore.".into(), None, cx);
        };
        let thread = m.thread_id;
        if let Some(row) = self.rows.iter().position(|r| r.thread_id == thread) {
            self.screen = Screen::Mailbox;
            if let Some(ix) = self.items.iter().position(|i| matches!(i, Item::Row(r) if *r == row)) {
                self.list.scroll_to_item(ix, ScrollStrategy::Nearest);
            }
            return self.open(thread, window, cx);
        }
        // Not in the list on screen, so go to where new mail is.
        self.unread_only = false;
        let inbox = View::Role(Role::Inbox, None);
        if self.view == inbox {
            self.screen = Screen::Mailbox;
            self.focus.focus(window, cx);
            self.reset(window, cx);
        } else {
            self.show(inbox, window, cx);
        }
        self.current = Some(thread);
        let me = self.me();
        self.reader.update(cx, |reader, cx| reader.open(thread, id, me, window, cx));
        self.mark(vec![thread], Op::Seen(true), cx);
        cx.notify();
    }

    fn step(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if self.rows.is_empty() {
            return;
        }
        let at = self.current.and_then(|t| self.rows.iter().position(|r| r.thread_id == t));
        let next = match at {
            Some(i) => (i as isize + by).clamp(0, self.rows.len() as isize - 1) as usize,
            None => 0,
        };
        self.open(self.rows[next].thread_id, window, cx);
        if let Some(ix) = self.items.iter().position(|i| matches!(i, Item::Row(r) if *r == next)) {
            self.list.scroll_to_item(ix, ScrollStrategy::Nearest);
        }
    }

    fn click(&mut self, thread: i64, m: Modifiers, window: &mut Window, cx: &mut Context<Self>) {
        if m.secondary(cx) {
            if self.selected.is_empty() {
                self.selected.extend(self.current);
            }
            self.toggle(thread, cx);
        } else if m.shift && self.current.is_some() {
            let find = |t| self.rows.iter().position(|r| Some(r.thread_id) == t);
            if let (Some(a), Some(b)) = (find(self.current), find(Some(thread))) {
                self.selected = self.rows[a.min(b)..=a.max(b)].iter().map(|r| r.thread_id).collect();
            }
        } else {
            self.open(thread, window, cx);
        }
        cx.notify();
    }

    fn toggle(&mut self, thread: i64, cx: &mut Context<Self>) {
        if !self.selected.remove(&thread) {
            self.selected.insert(thread);
        }
        cx.notify();
    }

    // ---- acting on conversations ----------------------------------------

    fn targets(&self) -> Vec<i64> {
        if self.selected.is_empty() { self.current.into_iter().collect() } else { self.selected.iter().copied().collect() }
    }

    fn picked(&self) -> Vec<&Row> {
        let t = self.targets();
        self.rows.iter().filter(|r| t.contains(&r.thread_id)).collect()
    }

    /// Read state and stars go to the server at once.
    fn mark(&mut self, threads: Vec<i64>, op: Op, cx: &mut Context<Self>) {
        let mut list = self.engine.store().thread_messages(&self.view, &threads).unwrap_or_default();
        match op {
            Op::Seen(to) => list.retain(|m| m.seen != to),
            Op::Flagged(false) => list.retain(|m| m.flagged),
            // One star is enough for a conversation.
            Op::Flagged(true) => {
                list.sort_by_key(|m| -m.date);
                let mut seen = HashSet::new();
                list.retain(|m| seen.insert(m.thread_id));
            }
            _ => {}
        }
        // Marking unread is a reminder; the newest message is enough.
        if op == Op::Seen(false) {
            list.sort_by_key(|m| -m.date);
            let mut seen = HashSet::new();
            list.retain(|m| seen.insert(m.thread_id));
        }
        for r in self.rows.iter_mut().filter(|r| threads.contains(&r.thread_id)) {
            match op {
                Op::Seen(to) => r.unread = !to,
                Op::Flagged(to) => r.starred = to,
                _ => {}
            }
        }
        let ids: Vec<_> = list.iter().map(|m| m.id).collect();
        if let Err(e) = self.engine.change(&ids, op, false) {
            self.say(format!("That didn't work: {e:#}"), None, cx);
        }
        cx.notify();
    }

    fn relocate(&mut self, op: Op, done: &str, window: &mut Window, cx: &mut Context<Self>) {
        let threads = self.targets();
        if threads.is_empty() {
            return;
        }
        let ids: Vec<_> = self.engine.store().thread_messages(&self.view, &threads).unwrap_or_default().iter().map(|m| m.id).collect();
        let n = threads.len();
        // Carry on with the conversation that takes its place.
        let next = self.current.filter(|c| threads.contains(c)).and_then(|c| {
            let at = self.rows.iter().position(|r| r.thread_id == c)?;
            let left = |r: &&Row| !threads.contains(&r.thread_id);
            self.rows[at..].iter().find(left).or_else(|| self.rows[..at].iter().rev().find(left)).map(|r| r.thread_id)
        });
        match self.engine.change(&ids, op, true) {
            Ok(ops) => {
                self.rows.retain(|r| !threads.contains(&r.thread_id));
                self.arrange();
                self.selected.clear();
                if self.current.is_some_and(|c| threads.contains(&c)) {
                    self.current = None;
                    self.reader.update(cx, |r, cx| r.close(window, cx));
                    if let Some(t) = next.filter(|_| n == 1) {
                        self.open(t, window, cx);
                    }
                }
                let text = if n == 1 { done.to_string() } else { format!("{done} {n} conversations") };
                self.say(text, Some(Undoable::Changes(ops)), cx);
            }
            Err(e) => self.say(format!("That didn't work: {e:#}"), None, cx),
        }
    }

    fn in_role(&self, role: Role) -> bool {
        match &self.view {
            View::Role(r, _) => *r == role,
            View::Folder(id) => self.folders.iter().any(|f| f.id == *id && f.role == role),
            _ => false,
        }
    }

    fn archive(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_role(Role::Archive) || self.in_role(Role::Trash) || self.in_role(Role::Spam) {
            self.relocate(Op::MoveRole(Role::Inbox), "Moved to Inbox", window, cx);
        } else {
            self.relocate(Op::MoveRole(Role::Archive), "Archived", window, cx);
        }
    }

    fn trash(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !(self.in_role(Role::Trash) || self.in_role(Role::Spam)) {
            return self.relocate(Op::MoveRole(Role::Trash), "Deleted", window, cx);
        }
        // From here it is gone for good, so this one asks first.
        let n = self.targets().len();
        if n == 0 {
            return;
        }
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |d, _, _| {
            let this = this.clone();
            d.title(if n == 1 { "Delete this conversation forever?".to_string() } else { format!("Delete {n} conversations forever?") })
                .description("It is removed from your mail server and can't be brought back.")
                .button_props(DialogButtonProps::default().ok_text("Delete forever").cancel_text("Keep").show_cancel(true))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| this.relocate(Op::Expunge, "Deleted forever", window, cx));
                    true
                })
        });
    }

    fn junk(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.in_role(Role::Spam) {
            self.relocate(Op::MoveRole(Role::Inbox), "Moved to Inbox", window, cx);
        } else {
            self.relocate(Op::MoveRole(Role::Spam), "Moved to Spam", window, cx);
        }
    }

    fn toggle_read(&mut self, cx: &mut Context<Self>) {
        let any = self.picked().iter().any(|r| r.unread);
        self.mark(self.targets(), Op::Seen(any), cx);
    }

    fn toggle_star(&mut self, cx: &mut Context<Self>) {
        let all = self.picked().iter().all(|r| r.starred);
        self.mark(self.targets(), Op::Flagged(!all), cx);
    }

    fn say(&mut self, text: String, undo: Option<Undoable>, cx: &mut Context<Self>) {
        self.settle();
        let id = self.next_toast;
        self.next_toast += 1;
        let hold = match undo {
            Some(_) => 7,
            None => 6 + text.len() as u64 / 40,
        };
        self.toast = Some(Toast { id, text, undo, folder: None });
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_secs(hold)).await;
            let _ = this.update(cx, |this, cx| {
                if this.toast.as_ref().is_some_and(|t| t.id == id) {
                    this.settle();
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// The chance to undo is over: let the server know.
    fn settle(&mut self) {
        if let Some(Toast { undo: Some(Undoable::Changes(ops)), .. }) = self.toast.take() {
            self.engine.release(&ops);
        }
    }

    fn undo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let toast = self.toast.as_ref().filter(|t| t.undo.is_some()).map(|t| t.id);
        let mail = self.outgoing.iter().filter(|o| o.left() > 0.).map(|o| (o.seq, o.id)).max();
        match mail {
            Some((seq, id)) if toast.is_none_or(|t| t < seq) => self.take_back(id, window, cx),
            _ => self.undo_changes(cx),
        }
    }

    fn undo_changes(&mut self, cx: &mut Context<Self>) {
        let Some(Toast { undo: Some(Undoable::Changes(ops)), .. }) = self.toast.take_if(|t| t.undo.is_some()) else { return };
        if let Err(e) = self.engine.undo(&ops) {
            self.say(format!("Couldn't undo: {e:#}"), None, cx);
        }
        self.reload(cx);
        cx.notify();
    }

    /// Back to writing, as if Send was never pressed.
    fn take_back(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        match self.engine.unsend(id) {
            Ok(Some(d)) => {
                self.outgoing.retain(|o| o.id != id);
                self.write(d, window, cx);
            }
            _ => self.say("Too late, it is already on its way.".into(), None, cx),
        }
        self.reload(cx);
        cx.notify();
    }

    fn send_now(&mut self, id: i64, cx: &mut Context<Self>) {
        match self.engine.hurry(id) {
            Ok(()) => self.outgoing.iter_mut().filter(|o| o.id == id).for_each(|o| o.due = unix()),
            Err(e) => self.say(format!("Couldn't send now: {e:#}"), None, cx),
        }
        cx.notify();
    }

    /// Keeps the countdowns moving for as long as there are any.
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::replace(&mut self.ticking, true) {
            return;
        }
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let wait = this.update_in(cx, |this, window, cx| {
                    let mut stuck = false;
                    this.outgoing.retain(|o| match o.sent {
                        Some(t) => t.elapsed() < Duration::from_secs(3),
                        None => {
                            let late = unix() > o.due + 30.;
                            stuck |= late;
                            !late
                        }
                    });
                    if stuck {
                        this.say("Still sending. Your email goes out as soon as the connection allows.".into(), None, cx);
                    }
                    cx.notify();
                    this.ticking = !this.outgoing.is_empty();
                    let moving = window.is_window_active() && this.outgoing.iter().any(|o| o.left() > 0.);
                    this.ticking.then_some(Duration::from_millis(if moving { 33 } else { 200 }))
                });
                let Ok(Some(wait)) = wait else { return };
                cx.background_executor().timer(wait).await;
            }
        })
        .detach();
    }

    // ---- writing --------------------------------------------------------

    fn write(&mut self, mut d: Draft, window: &mut Window, cx: &mut Context<Self>) {
        if self.accounts.is_empty() {
            return;
        }
        if d.account_id == 0 {
            // From the mailbox being looked at, else the first.
            d.account_id = match &self.view {
                View::Role(_, Some(a)) | View::Starred(Some(a)) => *a,
                View::Folder(f) => self.folders.iter().find(|x| x.id == *f).map_or(0, |x| x.account_id),
                _ => 0,
            };
        }
        if let Some((c, _)) = self.compose.take() {
            c.update(cx, |c, cx| c.save(cx));
        }
        let c = cx.new(|cx| Compose::new(self.engine.clone(), d, window, cx));
        let sub = cx.subscribe_in(&c, window, |this, _, e: &ComposeEvent, window, cx| match e {
            ComposeEvent::Closed => {
                this.compose = None;
                this.focus.focus(window, cx);
                this.reload(cx);
                cx.notify();
            }
            // Its fields are gone, and keys need somewhere to go.
            ComposeEvent::Minimized => this.focus.focus(window, cx),
            ComposeEvent::Send(d) => this.deliver(Draft::clone(d), window, cx),
        });
        self.compose = Some((c, sub));
        cx.notify();
    }

    fn deliver(&mut self, d: Draft, window: &mut Window, cx: &mut Context<Self>) {
        let subject = if d.subject.trim().is_empty() { "(No subject)".to_string() } else { d.subject.replace(['\n', '\r'], " ") };
        let delay = self.send_delay;
        let sending = self.engine.send(d, delay);
        cx.spawn_in(window, async move |this, cx| {
            let r = sending.await;
            let _ = this.update_in(cx, |this, window, cx| match r {
                Ok(id) => {
                    this.compose = None;
                    this.focus.focus(window, cx);
                    let due = this.engine.store().send_at(id).ok().flatten().map_or_else(unix, |t| t as f64);
                    let seq = this.next_toast;
                    this.next_toast += 1;
                    this.outgoing.push(Outgoing { id, seq, subject, due, delay: delay as f64, sent: None });
                    this.tick(window, cx);
                    cx.notify();
                }
                Err(e) => {
                    if let Some((c, _)) = &this.compose {
                        c.update(cx, |c, cx| c.failed(format!("{e:#}"), cx));
                    }
                }
            });
        })
        .detach();
    }

    fn answer(&mut self, kind: Reply, window: &mut Window, cx: &mut Context<Self>) {
        let Some(mut d) = self.reader.read(cx).reply(kind) else { return };
        let files = if kind == Reply::Forward { self.reader.read(cx).attachments() } else { vec![] };
        if files.is_empty() {
            return self.write(d, window, cx);
        }
        // Kept in memory-backed storage where the system has it, never next to the encrypted mail.
        let base = std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
        let dir = base.join(crate::preview::FORWARDED).join(engine::now().to_string());
        let engine = self.engine.clone();
        cx.spawn_in(window, async move |this, cx| {
            let mut missing = 0;
            for (id, a) in files {
                let made = private_dir(&dir);
                match engine.save_attachment(id, &a, dir.clone()).await {
                    Ok(p) if made => d.attachments.push(p),
                    _ => missing += 1,
                }
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.write(d, window, cx);
                if missing > 0 {
                    this.say("Some attachments couldn't be added. Check the list before you send.".into(), None, cx);
                }
            });
        })
        .detach();
    }

    fn retry_unsent(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if let Ok(Some(d)) = self.engine.unsend(id) {
            self.write(d, window, cx);
        }
    }

    // ---- accounts and settings ------------------------------------------

    fn add_account(&mut self, existing: Option<Account>, window: &mut Window, cx: &mut Context<Self>) {
        let can_cancel = !self.accounts.is_empty();
        let s = cx.new(|cx| Setup::new(self.engine.clone(), existing, can_cancel, window, cx));
        cx.subscribe_in(&s, window, |this, _, e: &SetupEvent, window, cx| {
            this.screen = Screen::Mailbox;
            this.focus.focus(window, cx);
            if let SetupEvent::Done(id) = e {
                this.status.insert(*id, Status::Syncing);
                this.reload(cx);
            }
            cx.notify();
        })
        .detach();
        self.screen = Screen::Setup(s);
        cx.notify();
    }

    fn remove_account(&mut self, a: Account, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.open_alert_dialog(cx, move |d, _, _| {
            let (this, a) = (this.clone(), a.clone());
            d.title(format!("Remove {}?", a.config.email))
                .description("Its mail and drafts are removed from this computer. Everything on the mail server stays as it is.")
                .button_props(DialogButtonProps::default().ok_text("Remove account").cancel_text("Keep").show_cancel(true))
                .on_ok(move |_, window, cx| {
                    let _ = this.update(cx, |this, cx| {
                        if let Err(e) = this.engine.remove_account(&a) {
                            this.say(format!("Couldn't remove the account: {e:#}"), None, cx);
                        }
                        this.accounts.retain(|x| x.id != a.id);
                        this.view = View::Role(Role::Inbox, None);
                        this.before_search = this.view.clone();
                        this.reset(window, cx);
                        if this.accounts.is_empty() {
                            this.add_account(None, window, cx);
                        }
                    });
                    true
                })
        });
    }

    fn set_appearance(&mut self, a: Appearance, window: &mut Window, cx: &mut Context<Self>) {
        self.appearance = a;
        let _ = self.engine.store().set_setting("appearance", a.key());
        self.recolor(window, cx);
    }

    fn recolor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        theme::apply(self.appearance, Some(window), cx);
        self.reader.update(cx, |r, cx| r.redraw(window, cx));
        cx.notify();
    }

    fn set_background(&mut self, on: bool, cx: &mut Context<Self>) {
        // The sample mailbox leaves the computer as it is.
        let done = if self.engine.is_demo() { Ok(()) } else { autostart::set(on) };
        match done.and_then(|()| self.engine.store().set_setting("background", if on { "on" } else { "off" })) {
            Ok(()) => self.background = on,
            Err(e) => self.say(format!("Couldn't change this: {e:#}"), None, cx),
        }
        cx.notify();
    }

    fn edit_signature(&mut self, a: &Account, window: &mut Window, cx: &mut Context<Self>) {
        let (name, sig) = (a.config.display_name.clone(), a.config.signature.clone());
        let name = cx.new(|cx| InputState::new(window, cx).default_value(name));
        let sig = cx.new(|cx| TextareaState::new(window, cx).rows(4).placeholder("Added below every new email").default_value(sig));
        self.signature = Some((a.id, name, sig));
        cx.notify();
    }

    fn save_signature(&mut self, cx: &mut Context<Self>) {
        let Some((id, name, sig)) = self.signature.take() else { return };
        if let Some(a) = self.accounts.iter_mut().find(|a| a.id == id) {
            a.config.display_name = name.read(cx).value().trim().to_string();
            a.config.signature = sig.read(cx).value().trim_end().to_string();
            if let Err(e) = self.engine.store().update_account(id, &a.config) {
                self.say(format!("Couldn't save: {e:#}"), None, cx);
            }
        }
        cx.notify();
    }

    /// Closing the window. In the background, sending goes on without it.
    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !session::stays(cx) {
            return self.may_quit(window, cx);
        }
        if let Some((c, _)) = &self.compose {
            c.update(cx, |c, cx| c.save(cx));
        }
        self.engine.finish();
        true
    }

    /// The email being written opens again after a restart.
    pub fn keep_place(&mut self, cx: &mut Context<Self>) {
        let Some((c, _)) = &self.compose else { return };
        let id = c.update(cx, |c, cx| {
            c.save(cx);
            c.draft_id()
        });
        if let Some(id) = id {
            let _ = self.engine.store().set_setting("reopen", &id.to_string());
        }
    }

    /// Quitting waits a moment when mail is still on its way out.
    pub fn may_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Some((c, _)) = &self.compose {
            c.update(cx, |c, cx| c.save(cx));
        }
        if self.closing || !self.engine.finish() {
            return true;
        }
        self.closing = true;
        self.outgoing.iter_mut().for_each(|o| o.due = o.due.min(unix()));
        self.say("Sending your email before closing…".into(), None, cx);
        cx.spawn_in(window, async move |this, cx| {
            for _ in 0..60 {
                cx.background_executor().timer(Duration::from_millis(200)).await;
                let waiting = this.update(cx, |this, _| this.engine.store().outbox().is_ok_and(|o| o.iter().any(|x| x.2.is_none())));
                if !waiting.unwrap_or(false) {
                    break;
                }
            }
            let _ = cx.update(|_, cx| cx.quit());
        })
        .detach();
        false
    }

    // ---- drawing --------------------------------------------------------

    fn title(&self) -> String {
        match &self.view {
            View::Role(r, _) => role_name(*r).into(),
            View::Starred(_) => "Starred".into(),
            View::Folder(id) => self.folders.iter().find(|f| f.id == *id).map(|f| f.name.clone()).unwrap_or_default(),
            View::Search(_) => "Results".into(),
        }
    }

    fn render_top(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        // The close button skips the window's own question, so ask here too.
        let close = cx.listener(|this, _: &ClickEvent, window, cx| {
            if this.may_close(window, cx) {
                window.remove_window();
            }
        });
        TitleBar::new().on_close_window(close).h(px(56.)).pl_4().bg(t.sidebar).border_b_0().child(
            h_flex()
                .w_full()
                .gap_4()
                .pr_3()
                .child(
                    h_flex()
                        .w(px(204.))
                        .flex_none()
                        .gap_2()
                        .child(img("liham/logo.svg").size(px(24.)))
                        .child(div().text_size(px(17.)).font_weight(FontWeight::BOLD).child("Liham"))
                        .when(self.engine.is_demo(), |d| {
                            d.child(div().text_size(px(12.)).text_color(t.muted_foreground).child("Demo mailbox"))
                        }),
                )
                // Nothing to search or set before there is an account.
                .when(!self.accounts.is_empty(), |d| {
                    d.child(
                        div().flex_1().max_w(px(620.)).occlude().child(
                            Input::new(&self.search)
                                .prefix(Icon::new(I::Search).size(px(16.)).text_color(t.muted_foreground))
                                .cleanable(true)
                                .aria_label("Search mail"),
                        ),
                    )
                    .child(div().flex_1())
                    .child(
                        Button::new("refresh")
                            .ghost()
                            .icon(Icon::new(I::RefreshCw))
                            .tooltip("Check for new mail")
                            .on_click(cx.listener(|this, _, _, _| this.engine.sync_now())),
                    )
                    .child(
                        Button::new("settings")
                            .ghost()
                            .icon(Icon::new(I::Settings))
                            .tooltip("Settings")
                            .selected(matches!(self.screen, Screen::Settings))
                            .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
                    )
                }),
        )
    }

    fn toggle_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(self.screen, Screen::Settings) {
            self.save_signature(cx);
            self.screen = Screen::Mailbox;
        } else if !self.accounts.is_empty() {
            self.screen = Screen::Settings;
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn nav(&self, id: String, icon: I, label: String, count: i64, view: View, slim: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let active = self.view == view && matches!(self.screen, Screen::Mailbox);
        let color = if active { t.sidebar_accent_foreground } else { t.sidebar_foreground };
        h_flex()
            .id(SharedString::from(id))
            .role(gpui_kit::Role::Button)
            .aria_label(label.clone())
            .h(px(34.))
            .px_3()
            .gap_3()
            .rounded(t.radius)
            .cursor_pointer()
            .text_size(px(14.))
            .text_color(color)
            .when(active, |d| d.bg(t.sidebar_accent).font_weight(FontWeight::SEMIBOLD))
            .when(!active, |d| d.hover(|s| s.bg(t.muted)))
            .on_click(cx.listener(move |this, _, window, cx| this.show(view.clone(), window, cx)))
            .child(Icon::new(icon).size(px(17.)).text_color(if active { color } else { t.muted_foreground }))
            .map(|d| {
                if slim {
                    let tip = if count > 0 { format!("{label} ({count})") } else { label };
                    return d
                        .justify_center()
                        .relative()
                        .when(count > 0, |d| d.child(div().absolute().top_1p5().right_2().size(px(7.)).rounded_full().bg(t.link)))
                        .tooltip(move |window, cx| component::tooltip::Tooltip::new(tip.clone()).build(window, cx));
                }
                d.child(div().flex_1().min_w_0().truncate().child(label))
                    .when(count > 0, |d| d.child(div().text_size(px(13.)).font_weight(FontWeight::SEMIBOLD).child(count.to_string())))
            })
            .test_support()
            .into_any_element()
    }

    fn render_sidebar(&self, slim: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let only = (self.accounts.len() == 1).then(|| self.accounts[0].id);
        let mut nav = vec![];
        for (role, icon) in ROLES {
            if role == Role::Drafts {
                nav.push(self.nav("nav-starred".into(), I::Star, "Starred".into(), 0, View::Starred(None), slim, cx));
            }
            let count = match role {
                Role::Inbox => self.unread(role, None),
                Role::Drafts => self.drafts.len() as i64,
                _ => 0,
            };
            nav.push(self.nav(format!("nav-{role:?}"), icon, role_name(role).into(), count, View::Role(role, None), slim, cx));
        }
        let mut sections = vec![];
        // A narrow window keeps the main folders and drops the rest.
        for a in self.accounts.iter().filter(|_| !slim) {
            let mut list = vec![];
            if only.is_none() {
                let mut mine: Vec<_> = self.folders.iter().filter(|f| f.account_id == a.id && f.role != Role::Other).collect();
                mine.sort_by_key(|f| ROLES.iter().position(|r| r.0 == f.role));
                for f in mine.into_iter().filter(|f| matches!(f.role, Role::Inbox | Role::Sent | Role::Archive)) {
                    let count = if f.role == Role::Inbox { f.unread } else { 0 };
                    let icon = ROLES.iter().find(|r| r.0 == f.role).map_or(I::Folder, |r| r.1);
                    let view = View::Role(f.role, Some(a.id));
                    list.push(self.nav(format!("nav-{}-{:?}", a.id, f.role), icon, role_name(f.role).into(), count, view, slim, cx));
                }
            }
            for f in self.folders.iter().filter(|f| f.account_id == a.id && f.role == Role::Other) {
                list.push(self.nav(format!("folder-{}", f.id), I::Folder, f.name.clone(), f.unread, View::Folder(f.id), slim, cx));
            }
            if list.is_empty() {
                continue;
            }
            let (id, open) = (a.id, !self.collapsed.contains(&a.id));
            let title = if only.is_some() { "Folders".to_string() } else { a.config.email.clone() };
            sections.push(
                v_flex()
                    .gap_0p5()
                    .pt_4()
                    .child(
                        h_flex()
                            .id(("account", id as u64))
                            .h(px(28.))
                            .px_3()
                            .gap_2()
                            .cursor_pointer()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.muted_foreground)
                            .hover(|s| s.text_color(t.foreground))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.collapsed.remove(&id) {
                                    this.collapsed.insert(id);
                                }
                                cx.notify();
                            }))
                            .child(div().flex_1().min_w_0().truncate().child(title))
                            .child(Icon::new(if open { I::ChevronDown } else { I::ChevronRight }).size(px(14.))),
                    )
                    .when(open, |d| d.children(list)),
            );
        }
        v_flex()
            .size_full()
            .bg(t.sidebar)
            .child(
                div().px_3().pt_1().pb_3().child(
                    Button::new("new")
                        .primary()
                        .w_full()
                        .h(px(40.))
                        .icon(Icon::new(I::SquarePen))
                        .when(!slim, |b| b.label("New email"))
                        .tooltip("New email (C)")
                        .on_click(cx.listener(|this, _, window, cx| this.write(Draft::default(), window, cx))),
                ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(v_flex().size_full().px_3().pb_4().gap_0p5().children(nav).children(sections).overflow_y_scrollbar()),
            )
            .child(self.render_status(slim, cx))
    }

    fn render_status(&self, slim: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let any = |f: fn(&Status) -> bool| self.status.values().any(f);
        let (icon, text, color) = if any(|s| matches!(s, Status::SignInFailed(_))) {
            (I::CircleAlert, "Sign-in needed", t.danger)
        } else if any(|s| matches!(s, Status::Offline(_))) {
            (I::CloudOff, "Offline. Trying again soon", t.warning)
        } else if self.status.is_empty() || any(|s| matches!(s, Status::Syncing)) {
            (I::RefreshCw, "Checking for mail…", t.muted_foreground)
        } else {
            (I::CircleCheck, "Up to date", t.muted_foreground)
        };
        let why = self.status.values().find_map(|s| match s {
            Status::Offline(w) | Status::SignInFailed(w) => Some(w.clone()),
            _ => None,
        });
        h_flex()
            .id("status")
            .h(px(40.))
            .flex_none()
            .px_6()
            .gap_2()
            .text_size(px(12.))
            .text_color(color)
            .child(Icon::new(icon).size(px(14.)))
            .when(slim, |d| d.px_0().justify_center())
            .when(!slim, |d| d.child(div().truncate().child(text)))
            .when_some(why.or(slim.then(|| text.into())), |d, w| {
                d.tooltip(move |window, cx| component::tooltip::Tooltip::new(w.clone()).build(window, cx))
            })
    }

    fn render_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let n = self.selected.len();
        let failed: Vec<_> =
            self.accounts.iter().filter(|a| matches!(self.status.get(&a.id), Some(Status::SignInFailed(_)))).cloned().collect();
        v_flex()
            .size_full()
            .bg(t.background)
            .child(
                h_flex()
                    .h(px(52.))
                    .flex_none()
                    .pl_5()
                    .pr_3()
                    .gap_2()
                    .child(div().flex_1().min_w_0().truncate().text_size(px(17.)).font_weight(FontWeight::SEMIBOLD).child(if n > 0 {
                        format!("{n} selected")
                    } else {
                        self.title()
                    }))
                    .when(n > 0, |d| {
                        d.child(Button::new("clear").ghost().small().label("Clear").on_click(cx.listener(|this, _, _, cx| {
                            this.selected.clear();
                            cx.notify();
                        })))
                    })
                    .when(n == 0 && !matches!(self.view, View::Search(_)), |d| {
                        d.child(
                            Button::new("unread")
                                .ghost()
                                .small()
                                .icon(Icon::new(I::ListFilter))
                                .label("Unread")
                                .tooltip("Show only unread mail")
                                .selected(self.unread_only)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.unread_only = !this.unread_only;
                                    this.reset(window, cx);
                                })),
                        )
                    }),
            )
            .children(failed.into_iter().map(|a| {
                let email = a.config.email.clone();
                let why = match self.status.get(&a.id) {
                    Some(Status::SignInFailed(w)) => format!("The server said: {w}"),
                    _ => String::new(),
                };
                h_flex()
                    .mx_3()
                    .mb_2()
                    .p_3()
                    .gap_2()
                    .rounded(t.radius)
                    .bg(t.muted)
                    .text_size(px(13.))
                    .child(Icon::new(I::CircleAlert).size(px(16.)).text_color(t.danger))
                    .child(
                        v_flex().flex_1().min_w_0().child(util::text(("failed", a.id as u64), format!("{email} couldn't sign in."))).child(
                            div().text_size(px(12.)).text_color(t.muted_foreground).child(util::text(("failed-why", a.id as u64), why)),
                        ),
                    )
                    .child(
                        Button::new(("signin", a.id as u64))
                            .outline()
                            .small()
                            .label("Sign in")
                            .on_click(cx.listener(move |this, _, window, cx| this.add_account(Some(a.clone()), window, cx))),
                    )
            }))
            .children(self.unsent.iter().map(|(id, d, why)| {
                let id = *id;
                h_flex()
                    .mx_3()
                    .mb_2()
                    .p_3()
                    .gap_2()
                    .rounded(t.radius)
                    .bg(t.muted)
                    .text_size(px(13.))
                    .child(Icon::new(I::CircleAlert).size(px(16.)).text_color(t.danger))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().truncate().font_weight(FontWeight::MEDIUM).child(format!("Not sent: {}", d.subject)))
                            .child(div().text_color(t.muted_foreground).child(util::text(("unsent-why", id as u64), why.clone()))),
                    )
                    .child(
                        Button::new(("unsent", id as u64))
                            .outline()
                            .small()
                            .label("Open")
                            .on_click(cx.listener(move |this, _, window, cx| this.retry_unsent(id, window, cx))),
                    )
            }))
            .child(if self.items.is_empty() {
                self.render_empty(cx)
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .relative()
                    .child(
                        v_virtual_list(cx.entity(), "conversations", self.sizes.clone(), Self::render_items)
                            .track_scroll(&self.list)
                            .size_full(),
                    )
                    .vertical_scrollbar(&self.list)
                    .into_any_element()
            })
    }

    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let syncing = self.status.values().any(|s| matches!(s, Status::Syncing));
        if !self.loaded || (syncing && matches!(self.view, View::Role(Role::Inbox, _)) && !self.unread_only) {
            return v_flex()
                .flex_1()
                .px_5()
                .pt_2()
                .gap_6()
                .children((0..6).map(|i| {
                    use component::skeleton::Skeleton;
                    h_flex().items_start().gap_3().child(Skeleton::new().size(px(36.)).rounded_full()).child(
                        v_flex()
                            .flex_1()
                            .gap_2()
                            .child(Skeleton::new().h(px(12.)).w(relative(0.4 + 0.07 * (i % 3) as f32)))
                            .child(Skeleton::new().h(px(12.)).w(relative(0.9 - 0.1 * (i % 2) as f32))),
                    )
                }))
                .into_any_element();
        }
        let (icon, title, text) = match &self.view {
            _ if self.unread_only => (I::MailOpen, "Nothing unread", "You have read everything here."),
            View::Search(_) => {
                (I::Search, "No matches", "Try fewer words, or narrow it down with from:, to:, subject:, is:unread or has:attachment.")
            }
            View::Role(Role::Inbox, _) => (I::Inbox, "Inbox is empty", "New mail shows up here by itself."),
            View::Role(Role::Drafts, _) => (I::FilePen, "No drafts", "Emails you start are saved here as you write."),
            View::Role(Role::Trash, _) => (I::Trash, "Trash is empty", "Mail you delete stays here until your provider clears it."),
            View::Role(Role::Spam, _) => (I::ShieldAlert, "No spam", "Suspicious mail lands here."),
            View::Role(Role::Archive, _) => (I::Archive, "Nothing archived", "Press E on a conversation to file it here."),
            View::Role(Role::Sent, _) => (I::Send, "Nothing sent yet", "Emails you send are kept here."),
            View::Starred(_) => (I::Star, "Nothing starred", "Press S on a conversation to find it back here."),
            _ => (I::Folder, "This folder is empty", "Move mail here with the folder button above a conversation."),
        };
        v_flex()
            .flex_1()
            .items_center()
            .pt(px(96.))
            .px_8()
            .gap_2()
            .child(Icon::new(icon).size(px(28.)).text_color(t.muted_foreground))
            .child(div().pt_2().text_size(px(15.)).font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().max_w(px(280.)).text_center().text_size(px(13.)).line_height(px(20.)).text_color(t.muted_foreground).child(text))
            .into_any_element()
    }

    fn render_items(&mut self, range: Range<usize>, _: &mut Window, cx: &mut Context<Self>) -> Vec<AnyElement> {
        // Near the end of what is loaded: get more.
        if range.end + 60 > self.items.len() && self.rows.len() == self.limit {
            self.limit += 800;
            self.reload(cx);
        }
        range.filter_map(|ix| self.items.get(ix).map(|i| div().w_full().px_2().child(self.render_item(i, cx)).into_any_element())).collect()
    }

    fn render_item(&self, item: &Item, cx: &mut Context<Self>) -> AnyElement {
        let t = cx.theme().clone();
        let dark = t.mode.is_dark();
        match item {
            Item::Heading(s) => h_flex()
                .h(px(HEADING))
                .items_end()
                .pb_1p5()
                .px_3()
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(t.muted_foreground)
                .child(s.clone())
                .into_any_element(),
            Item::Draft(i) => {
                let Some((d, at)) = self.drafts.get(*i) else { return div().into_any_element() };
                let draft = d.clone();
                let to =
                    if d.to.trim().is_empty() { "No recipient yet".to_string() } else { d.to.trim().trim_end_matches(',').to_string() };
                let row = RowText {
                    name: to,
                    unread: false,
                    date: *at,
                    subject: &d.subject,
                    snippet: d.body.trim(),
                    files: !d.attachments.is_empty(),
                    count: 1,
                    starred: false,
                };
                frame(("draft", d.id.unwrap_or(0) as u64).into(), false, &t)
                    .on_click(cx.listener(move |this, _, window, cx| this.write(draft.clone(), window, cx)))
                    .child(
                        div()
                            .size(px(36.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Icon::new(I::FilePen).size(px(18.)).text_color(t.muted_foreground)),
                    )
                    .child(lines(row, &t))
                    .into_any_element()
            }
            Item::Row(i) => {
                let Some(r) = self.rows.get(*i) else { return div().into_any_element() };
                let thread = r.thread_id;
                let picked = self.selected.contains(&thread);
                let active = picked || (self.selected.is_empty() && self.current == Some(thread));
                let sent = self.in_role(Role::Sent) || self.in_role(Role::Drafts);
                let name = if sent {
                    format!("To: {}", util::people(&r.to, &self.me()))
                } else if self.accounts.iter().any(|a| a.config.email.eq_ignore_ascii_case(&r.from.email)) {
                    "You".into()
                } else {
                    r.from.label().to_string()
                };
                let person = if sent { r.to.first().unwrap_or(&r.from) } else { &r.from };
                let row = RowText {
                    name: name.clone(),
                    unread: r.unread,
                    date: r.date,
                    subject: &r.subject,
                    snippet: &r.snippet,
                    files: r.has_attachments,
                    count: r.count,
                    starred: r.starred,
                };
                let this = cx.entity();
                frame(("row", thread as u64).into(), active, &t)
                    .role(gpui_kit::Role::Button)
                    .aria_label(format!("{name}, {}", r.subject))
                    .on_click(cx.listener(move |this, e: &ClickEvent, window, cx| this.click(thread, e.modifiers(), window, cx)))
                    .child(
                        div()
                            .id(("pick", thread as u64))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.toggle(thread, cx);
                            }))
                            .child(if picked {
                                div()
                                    .size(px(36.))
                                    .rounded_full()
                                    .bg(t.primary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(Icon::new(I::Check).size(px(18.)).text_color(t.primary_foreground))
                                    .into_any_element()
                            } else {
                                avatar(person, 36., dark).into_any_element()
                            }),
                    )
                    .child(lines(row, &t))
                    .test_support()
                    .context_menu(move |menu, _, cx| {
                        this.update(cx, |this, cx| {
                            if !this.selected.contains(&thread) {
                                this.selected = HashSet::from([thread]);
                                cx.notify();
                            }
                        });
                        Self::menu(&this, menu, cx)
                    })
                    .into_any_element()
            }
        }
    }

    fn menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let m = this.read(cx);
        let picked = m.picked();
        let unread = picked.iter().any(|r| r.unread);
        let starred = !picked.is_empty() && picked.iter().all(|r| r.starred);
        let back = m.in_role(Role::Archive) || m.in_role(Role::Trash) || m.in_role(Role::Spam);
        let item = |label: &'static str, icon: I, f: fn(&mut Self, &mut Window, &mut Context<Self>)| {
            let this = this.clone();
            PopupMenuItem::new(label).icon(Icon::new(icon)).on_click(move |_, window, cx| this.update(cx, |this, cx| f(this, window, cx)))
        };
        menu.item(item(if back { "Move to Inbox" } else { "Archive" }, if back { I::Inbox } else { I::Archive }, Self::archive))
            .item(item("Delete", I::Trash, Self::trash))
            .item(item(if m.in_role(Role::Spam) { "Not spam" } else { "Report spam" }, I::ShieldAlert, Self::junk))
            .separator()
            .item(item(if unread { "Mark as read" } else { "Mark as unread" }, if unread { I::MailOpen } else { I::Mail }, |m, _, cx| {
                m.toggle_read(cx)
            }))
            .item(item(if starred { "Remove star" } else { "Star" }, I::Star, |m, _, cx| m.toggle_star(cx)))
    }

    /// Folders the selection can go to: those of its own account.
    fn move_menu(this: &Entity<Self>, menu: PopupMenu, cx: &App) -> PopupMenu {
        let m = this.read(cx);
        let accounts: HashSet<AccountId> = m.picked().iter().map(|r| r.account_id).collect();
        if accounts.len() != 1 {
            return menu.label("Select mail from one account to move it");
        }
        let mut list: Vec<_> = m
            .folders
            .iter()
            .filter(|f| accounts.contains(&f.account_id) && !matches!(f.role, Role::Drafts | Role::Sent))
            .filter(|f| m.view != View::Folder(f.id) && (f.role == Role::Other || !m.in_role(f.role)))
            .collect();
        list.sort_by_key(|f| (f.role.code(), f.name.to_lowercase()));
        list.into_iter().fold(menu.scrollable(true).max_h(px(420.)), |menu, f| {
            let (this, id) = (this.clone(), f.id);
            let name = if f.role == Role::Other { f.name.clone() } else { role_name(f.role).to_string() };
            let done = format!("Moved to {name}");
            let icon = ROLES.iter().find(|r| r.0 == f.role).map_or(I::Folder, |r| r.1);
            menu.item(
                PopupMenuItem::new(name)
                    .icon(Icon::new(icon))
                    .on_click(move |_, window, cx| this.update(cx, |this, cx| this.relocate(Op::MoveFolder(id), &done, window, cx))),
            )
        })
    }

    fn render_toolbar(&self, slim: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let picked = self.picked();
        let none = self.targets().is_empty();
        let unread = picked.iter().any(|r| r.unread);
        let starred = !picked.is_empty() && picked.iter().all(|r| r.starred);
        let single = self.selected.is_empty() && self.reader.read(cx).thread.is_some();
        let others = single && self.reader.read(cx).has_others();
        let back = self.in_role(Role::Archive) || self.in_role(Role::Trash) || self.in_role(Role::Spam);
        let this = cx.entity();
        let b = |id: &'static str, icon: I, tip: &'static str| Button::new(id).ghost().icon(Icon::new(icon)).tooltip(tip).disabled(none);
        h_flex()
            .h(px(52.))
            .flex_none()
            .px_5()
            .gap_1()
            .border_b_1()
            .border_color(t.border)
            .child(
                b("archive", if back { I::Inbox } else { I::Archive }, if back { "Move to Inbox (E)" } else { "Archive (E)" })
                    .on_click(cx.listener(|this, _, window, cx| this.archive(window, cx))),
            )
            .child(b("delete", I::Trash, "Delete (#)").on_click(cx.listener(|this, _, window, cx| this.trash(window, cx))))
            .child(
                b("spam", I::ShieldAlert, if self.in_role(Role::Spam) { "Not spam (!)" } else { "Report spam (!)" })
                    .on_click(cx.listener(|this, _, window, cx| this.junk(window, cx))),
            )
            .child(div().w(px(1.)).h(px(20.)).mx_1().bg(t.border))
            .child(
                b("read", if unread { I::MailOpen } else { I::Mail }, if unread { "Mark as read (U)" } else { "Mark as unread (U)" })
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_read(cx))),
            )
            .child(
                Button::new("star")
                    .ghost()
                    .icon(if starred {
                        Icon::default().path("liham/star-filled.svg").text_color(theme::star(t.mode.is_dark()))
                    } else {
                        Icon::new(I::Star)
                    })
                    .tooltip(if starred { "Remove star (S)" } else { "Star (S)" })
                    .disabled(none)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_star(cx))),
            )
            .child(
                Button::new("move")
                    .ghost()
                    .icon(Icon::new(I::FolderInput))
                    .tooltip("Move to a folder")
                    .disabled(none)
                    .dropdown_menu(move |menu, _, cx| Self::move_menu(&this, menu, cx)),
            )
            .child(div().flex_1())
            .when(single, |d| {
                d.child(
                    Button::new("reply")
                        .ghost()
                        .icon(Icon::new(I::Reply))
                        .when(!slim, |b| b.label("Reply"))
                        .tooltip("Reply (R)")
                        .on_click(cx.listener(|this, _, window, cx| this.answer(Reply::Sender, window, cx))),
                )
                .when(others, |d| {
                    d.child(
                        Button::new("reply-all")
                            .ghost()
                            .icon(Icon::new(I::ReplyAll))
                            .tooltip("Reply all (A)")
                            .on_click(cx.listener(|this, _, window, cx| this.answer(Reply::All, window, cx))),
                    )
                })
                .child(
                    Button::new("forward")
                        .ghost()
                        .icon(Icon::new(I::Forward))
                        .tooltip("Forward (F)")
                        .on_click(cx.listener(|this, _, window, cx| this.answer(Reply::Forward, window, cx))),
                )
            })
    }

    fn render_reading(&self, slim: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let n = self.selected.len();
        let open = n == 0 && self.reader.read(cx).thread.is_some();
        v_flex().size_full().bg(t.background).child(self.render_toolbar(slim, cx)).child(if open {
            div().flex_1().min_h_0().child(self.reader.clone()).into_any_element()
        } else {
            let (icon, text) = if n > 0 {
                (I::Mail, if n == 1 { "1 conversation selected".to_string() } else { format!("{n} conversations selected") })
            } else {
                (I::MailOpen, "Select a conversation to read it".to_string())
            };
            v_flex()
                .flex_1()
                .items_center()
                .justify_center()
                .gap_3()
                .pb(px(80.))
                .text_size(px(14.))
                .text_color(t.muted_foreground)
                .child(Icon::new(icon).size(px(30.)))
                .child(text)
                .into_any_element()
        })
    }

    /// Colours that stand out from the page: background, text, links.
    fn toast_colors(cx: &App) -> (Hsla, Hsla, Hsla) {
        if cx.theme().mode.is_dark() {
            (rgb(0xe7ebf0).into(), rgb(0x17212c).into(), rgb(0x0b5fd3).into())
        } else {
            (rgb(0x1d2834).into(), rgb(0xf4f6f9).into(), rgb(0x9cc4ff).into())
        }
    }

    fn toast_action(id: impl Into<ElementId>, label: &'static str, cx: &App) -> Stateful<Div> {
        let (_, fg, link) = Self::toast_colors(cx);
        div()
            .id(id)
            .role(gpui_kit::Role::Button)
            .aria_label(label)
            .flex_none()
            .px_2()
            .py_1()
            .rounded(px(5.))
            .cursor_pointer()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(link)
            .hover(move |s| s.bg(fg.opacity(0.12)))
            .child(label)
    }

    fn render_outgoing(&self, o: &Outgoing, cx: &mut Context<Self>) -> AnyElement {
        let (bg, fg, link) = Self::toast_colors(cx);
        let (id, left) = (o.id, o.left());
        let key = id as u64;
        let title = match o.sent {
            Some(_) => "Sent".to_string(),
            None if left > 0. => format!("Sending in {} s", left.ceil()),
            None => "Sending…".to_string(),
        };
        h_flex()
            .occlude()
            .relative()
            .overflow_hidden()
            .w(px(400.))
            .min_h(px(58.))
            .pl_4()
            .pr_2()
            .py_2()
            .gap_1()
            .rounded(px(9.))
            .shadow_lg()
            .bg(bg)
            .text_color(fg)
            .text_size(px(14.))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().font_weight(FontWeight::MEDIUM).child(title))
                    .child(div().truncate().text_size(px(13.)).text_color(fg.opacity(0.75)).child(o.subject.clone())),
            )
            .when(left > 0., |d| {
                d.child(
                    Self::toast_action(("send-now", key), "Send now", cx)
                        .on_click(cx.listener(move |this, _, _, cx| this.send_now(id, cx)))
                        .test_support(),
                )
                .child(
                    Self::toast_action(("take-back", key), "Undo", cx)
                        .on_click(cx.listener(move |this, _, window, cx| this.take_back(id, window, cx)))
                        .test_support(),
                )
                // Runs out together with the chance to undo.
                .child(
                    div()
                        .absolute()
                        .left(px(9.))
                        .right(px(9.))
                        .bottom_0()
                        .h(px(3.))
                        .child(div().h_full().rounded_t(px(2.)).bg(link).w(relative((left / o.delay.max(1.)) as f32))),
                )
            })
            .with_animation(("outgoing", key), Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()), |d, x| {
                d.opacity(x)
            })
            .into_any_element()
    }

    fn render_toasts(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if self.toast.is_none() && self.outgoing.is_empty() {
            return None;
        }
        let cards: Vec<_> = self.outgoing.iter().map(|o| self.render_outgoing(o, cx)).collect();
        Some(v_flex().absolute().bottom_4().left_4().items_start().gap_2().children(cards).children(self.render_toast(cx)))
    }

    fn render_toast(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let toast = self.toast.as_ref()?;
        let (bg, fg, _) = Self::toast_colors(cx);
        let folder = toast.folder.clone();
        Some(
            div().child(
                h_flex()
                    .occlude()
                    .max_w(px(620.))
                    .min_h(px(44.))
                    .pl_4()
                    .pr_2()
                    .py_1p5()
                    .gap_3()
                    .rounded(px(9.))
                    .shadow_lg()
                    .bg(bg)
                    .text_color(fg)
                    .text_size(px(14.))
                    .child(div().min_w_0().child(util::text(("toast-text", toast.id), toast.text.clone())))
                    .when(toast.undo.is_some(), |d| {
                        d.child(
                            Self::toast_action("undo", "Undo", cx)
                                .on_click(cx.listener(|this, _, _, cx| this.undo_changes(cx)))
                                .test_support(),
                        )
                    })
                    .when_some(folder, |d, p| {
                        d.child(
                            Self::toast_action("show-file", "Show in folder", cx)
                                .on_click(move |_, _, cx| cx.reveal_path(&p))
                                .test_support(),
                        )
                    })
                    .child(
                        div()
                            .id("dismiss")
                            .role(gpui_kit::Role::Button)
                            .aria_label("Dismiss")
                            .p_1p5()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .hover(|s| s.bg(fg.opacity(0.12)))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.settle();
                                cx.notify();
                            }))
                            .child(Icon::new(I::X).size(px(15.)).text_color(fg)),
                    )
                    .with_animation(
                        ("toast", toast.id),
                        Animation::new(Duration::from_millis(180)).with_easing(ease_out_quint()),
                        |d, x| d.opacity(x).mb(px(-8. * (1. - x))),
                    ),
            ),
        )
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let heading = |s: &'static str| div().text_size(px(16.)).font_weight(FontWeight::SEMIBOLD).child(s);
        let line = |title: &'static str, text: &'static str| {
            h_flex().gap_6().py_3().border_b_1().border_color(t.border).child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().text_size(px(14.)).child(title))
                    .child(div().text_size(px(13.)).text_color(t.muted_foreground).child(text)),
            )
        };
        let accounts: Vec<_> = self
            .accounts
            .iter()
            .map(|a| {
                let (edit, remove) = (a.clone(), a.clone());
                let editing = self.signature.as_ref().filter(|s| s.0 == a.id);
                v_flex()
                    .py_3()
                    .gap_3()
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        h_flex()
                            .gap_3()
                            .child(avatar(&Address::new(a.config.display_name.clone(), a.config.email.clone()), 36., t.mode.is_dark()))
                            .child(
                                v_flex().flex_1().min_w_0().child(div().truncate().text_size(px(14.)).child(a.config.email.clone())).child(
                                    div().truncate().text_size(px(13.)).text_color(t.muted_foreground).child(
                                        match self.status.get(&a.id) {
                                            Some(Status::Offline(w)) => format!("Offline: {w}"),
                                            Some(Status::SignInFailed(_)) => "Needs its password again".into(),
                                            _ => a.config.imap.host.clone(),
                                        },
                                    ),
                                ),
                            )
                            .when(editing.is_none(), |d| {
                                d.child(
                                    Button::new(("edit", a.id as u64))
                                        .ghost()
                                        .small()
                                        .label("Name and signature")
                                        .on_click(cx.listener(move |this, _, window, cx| this.edit_signature(&edit, window, cx))),
                                )
                            })
                            .child(
                                Button::new(("remove", a.id as u64))
                                    .ghost()
                                    .small()
                                    .label("Remove")
                                    .on_click(cx.listener(move |this, _, window, cx| this.remove_account(remove.clone(), window, cx))),
                            ),
                    )
                    .when_some(editing, |d, (_, name, sig)| {
                        d.child(
                            v_flex()
                                .pl(px(48.))
                                .gap_3()
                                .child(v_flex().gap_1p5().child(div().text_size(px(13.)).child("Your name")).child(Input::new(name)))
                                .child(v_flex().gap_1p5().child(div().text_size(px(13.)).child("Signature")).child(Textarea::new(sig)))
                                .child(
                                    h_flex().child(
                                        Button::new("save-signature")
                                            .primary()
                                            .small()
                                            .label("Save")
                                            .on_click(cx.listener(|this, _, _, cx| this.save_signature(cx))),
                                    ),
                                ),
                        )
                    })
            })
            .collect();
        let choice = |id: &'static str, label: &'static str, a: Appearance, cx: &mut Context<Self>| {
            Button::new(id)
                .outline()
                .small()
                .label(label)
                .selected(self.appearance == a)
                .on_click(cx.listener(move |this, _, window, cx| this.set_appearance(a, window, cx)))
        };
        let looks = h_flex()
            .gap_2()
            .child(choice("look-system", "System", Appearance::System, cx))
            .child(choice("look-light", "Light", Appearance::Light, cx))
            .child(choice("look-dark", "Dark", Appearance::Dark, cx));
        let delays = h_flex().gap_2().children([(0, "Off"), (10, "10 s"), (30, "30 s")].map(|(s, label)| {
            Button::new(("delay", s as u64)).outline().small().label(label).selected(self.send_delay == s).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.send_delay = s;
                    let _ = this.engine.store().set_setting("send_delay", &s.to_string());
                    cx.notify();
                },
            ))
        }));
        div().size_full().bg(t.background).child(
            v_flex()
                .size_full()
                .items_center()
                .child(
                    v_flex()
                        .w(px(640.))
                        .py_8()
                        .gap_8()
                        .child(
                            h_flex().child(div().flex_1().text_size(px(22.)).font_weight(FontWeight::SEMIBOLD).child("Settings")).child(
                                Button::new("done")
                                    .outline()
                                    .label("Done")
                                    .on_click(cx.listener(|this, _, window, cx| this.toggle_settings(window, cx))),
                            ),
                        )
                        .child(
                            v_flex().child(heading("Accounts")).children(accounts).child(
                                h_flex().pt_3().child(
                                    Button::new("add")
                                        .outline()
                                        .icon(Icon::new(I::Plus))
                                        .label("Add account")
                                        .on_click(cx.listener(|this, _, window, cx| this.add_account(None, window, cx))),
                                ),
                            ),
                        )
                        .child(
                            v_flex()
                                .child(heading("General"))
                                .child(line("Appearance", "System follows your desktop.").child(looks))
                                .child(line("Undo send", "How long an email waits, so you can take it back.").child(delays))
                                .child(line("Notifications", "Tell me about new mail while I'm not looking at Liham.").child(
                                    Switch::new("notify").checked(self.notify).accessibility_label("Notifications").on_click(cx.listener(
                                        |this, on: &bool, _, cx| {
                                            this.notify = *on;
                                            let _ = this.engine.store().set_setting("notify", if *on { "on" } else { "off" });
                                            cx.notify();
                                        },
                                    )),
                                ))
                                .child(
                                    line("Sound", "Play a short chime with each notification.").child(
                                        Switch::new("sound")
                                            .checked(self.sound && self.notify)
                                            .disabled(!self.notify)
                                            .accessibility_label("Sound")
                                            .on_click(cx.listener(|this, on: &bool, _, cx| {
                                                this.sound = *on;
                                                let _ = this.engine.store().set_setting("sound", if *on { "on" } else { "off" });
                                                // Let them hear what they turned on.
                                                if *on {
                                                    sound::chime();
                                                }
                                                cx.notify();
                                            })),
                                    ),
                                )
                                .child(
                                    line(
                                        "Run in the background",
                                        "Keep checking for mail after the window is closed, and start when I log in. Ctrl Q still quits.",
                                    )
                                    .child(
                                        Switch::new("background")
                                            .checked(self.background)
                                            .accessibility_label("Run in the background")
                                            .on_click(cx.listener(|this, on: &bool, _, cx| this.set_background(*on, cx))),
                                    ),
                                ),
                        )
                        .child(v_flex().child(heading("Keyboard shortcuts")).child(h_flex().flex_wrap().pt_2().children(SHORTCUTS.map(
                            |(what, keys)| {
                                h_flex()
                                    .w(relative(0.5))
                                    .h(px(32.))
                                    .pr_8()
                                    .text_size(px(13.))
                                    .child(div().flex_1().child(what))
                                    .child(div().text_color(t.muted_foreground).font_weight(FontWeight::MEDIUM).child(keys))
                            },
                        )))),
                )
                .overflow_y_scrollbar(),
        )
    }
}

const ROLES: [(Role, I); 6] = [
    (Role::Inbox, I::Inbox),
    (Role::Drafts, I::FilePen),
    (Role::Sent, I::Send),
    (Role::Archive, I::Archive),
    (Role::Spam, I::ShieldAlert),
    (Role::Trash, I::Trash),
];

fn role_name(r: Role) -> &'static str {
    match r {
        Role::Inbox => "Inbox",
        Role::Drafts => "Drafts",
        Role::Sent => "Sent",
        Role::Archive => "Archive",
        Role::Spam => "Spam",
        Role::Trash => "Trash",
        Role::Other => "Folder",
    }
}

struct RowText<'a> {
    name: String,
    unread: bool,
    date: i64,
    subject: &'a str,
    snippet: &'a str,
    files: bool,
    count: i64,
    starred: bool,
}

fn frame(id: ElementId, active: bool, t: &component::Theme) -> Stateful<Div> {
    let hover = t.list_hover;
    h_flex()
        .id(id)
        .w_full()
        .h(px(ROW))
        .px_3()
        .gap_3()
        .rounded(t.radius)
        .cursor_pointer()
        .when(active, |d| d.bg(t.list_active))
        .when(!active, |d| d.hover(move |s| s.bg(hover)))
}

fn lines(r: RowText, t: &component::Theme) -> impl IntoElement {
    let muted = t.muted_foreground;
    let strong = if r.unread { FontWeight::BOLD } else { FontWeight::NORMAL };
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_0p5()
        .child(
            h_flex()
                .gap_2()
                .child(
                    h_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1p5()
                        .child(div().min_w_0().truncate().text_size(px(14.)).font_weight(strong).child(r.name))
                        .when(r.count > 1, |d| d.child(div().flex_none().text_size(px(12.)).text_color(muted).child(r.count.to_string()))),
                )
                .when(r.starred, |d| {
                    d.child(Icon::default().path("liham/star-filled.svg").size(px(13.)).text_color(theme::star(t.mode.is_dark())))
                })
                .when(r.files, |d| d.child(Icon::new(I::Paperclip).size(px(13.)).text_color(muted)))
                .child(
                    div()
                        .flex_none()
                        .text_size(px(12.))
                        .font_weight(if r.unread { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                        .text_color(if r.unread { t.link } else { muted })
                        .child(util::short_date(r.date, chrono::Local::now())),
                ),
        )
        .child(
            div()
                .truncate()
                .text_size(px(13.))
                .font_weight(if r.unread { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                .child(if r.subject.is_empty() { "(No subject)".to_string() } else { r.subject.replace(['\n', '\r'], " ") }),
        )
        .child(
            h_flex()
                .gap_2()
                .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(muted).child(r.snippet.replace(['\n', '\r'], " ")))
                .when(r.unread, |d| d.child(div().flex_none().size(px(8.)).rounded_full().bg(t.link))),
        )
}

/// A folder only this user can read.
fn private_dir(dir: &std::path::Path) -> bool {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
    b.create(dir).is_ok()
}

impl Render for Mail {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let slim = window.viewport_size().width < px(1020.);
        let content = match &self.screen {
            Screen::Setup(s) => s.clone().into_any_element(),
            Screen::Settings => self.render_settings(cx).into_any_element(),
            Screen::Mailbox => h_resizable("panes")
                .child(
                    resizable_panel().size(px(if slim { 330. } else { 390. })).size_range(px(280.)..px(620.)).child(self.render_list(cx)),
                )
                .child(resizable_panel().child(self.render_reading(slim, cx)))
                .into_any_element(),
        };
        let has_mail = !self.accounts.is_empty();
        let mailbox = h_flex()
            .size_full()
            .items_start()
            .track_focus(&self.focus)
            // Shortcuts are single letters, so they only exist where nothing is typed.
            .key_context(if matches!(self.screen, Screen::Mailbox) { "Mailbox" } else { "Page" })
            .on_action(cx.listener(|this, _: &Next, window, cx| this.step(1, window, cx)))
            .on_action(cx.listener(|this, _: &Previous, window, cx| this.step(-1, window, cx)))
            .on_action(cx.listener(|this, _: &OpenCurrent, window, cx| match this.current {
                Some(c) => this.open(c, window, cx),
                None => this.step(1, window, cx),
            }))
            .on_action(cx.listener(|this, _: &ToggleSelect, _, cx| {
                if let Some(c) = this.current {
                    this.toggle(c, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| {
                this.selected = this.rows.iter().map(|r| r.thread_id).collect();
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &Archive, window, cx| this.archive(window, cx)))
            .on_action(cx.listener(|this, _: &Trash, window, cx| this.trash(window, cx)))
            .on_action(cx.listener(|this, _: &Junk, window, cx| this.junk(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleRead, _, cx| this.toggle_read(cx)))
            .on_action(cx.listener(|this, _: &ToggleStar, _, cx| this.toggle_star(cx)))
            .on_action(cx.listener(|this, _: &AnswerSender, window, cx| this.answer(Reply::Sender, window, cx)))
            .on_action(cx.listener(|this, _: &AnswerAll, window, cx| this.answer(Reply::All, window, cx)))
            .on_action(cx.listener(|this, _: &ForwardMail, window, cx| this.answer(Reply::Forward, window, cx)))
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo(window, cx)))
            .on_action(cx.listener(|this, _: &Back, window, cx| {
                if matches!(this.screen, Screen::Settings) {
                    this.toggle_settings(window, cx);
                } else if matches!(this.screen, Screen::Setup(_)) {
                    if !this.accounts.is_empty() {
                        this.screen = Screen::Mailbox;
                        this.focus.focus(window, cx);
                    }
                } else if !this.selected.is_empty() {
                    this.selected.clear();
                } else if this.current.take().is_some() {
                    this.reader.update(cx, |r, cx| r.close(window, cx));
                } else if matches!(this.view, View::Search(_)) {
                    this.show(this.before_search.clone(), window, cx);
                }
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.reader.update(cx, |r, cx| r.scroll_by(1., cx))))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.reader.update(cx, |r, cx| r.scroll_by(-1., cx))))
            .on_action(cx.listener(|this, _: &GoInbox, window, cx| this.show(View::Role(Role::Inbox, None), window, cx)))
            .on_action(cx.listener(|this, _: &GoStarred, window, cx| this.show(View::Starred(None), window, cx)))
            .on_action(cx.listener(|this, _: &GoSent, window, cx| this.show(View::Role(Role::Sent, None), window, cx)))
            .on_action(cx.listener(|this, _: &GoDrafts, window, cx| this.show(View::Role(Role::Drafts, None), window, cx)))
            .on_action(cx.listener(|this, _: &CopyText, _, cx| {
                match this.reader.read(cx).selected_text() {
                    Some(s) => cx.write_to_clipboard(ClipboardItem::new_string(s)),
                    // Text outside the mail itself is copied by the window's root.
                    None => cx.propagate(),
                }
            }))
            // A click anywhere drops the selection; a mail then starts its own.
            .capture_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, _, cx| {
                if e.button == MouseButton::Left {
                    this.reader.read(cx).deselect();
                }
            }))
            .when(has_mail, |d| {
                d.child(div().w(px(if slim { 64. } else { 236. })).h_full().flex_none().child(self.render_sidebar(slim, cx)))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .when(has_mail, |d| d.border_l_1().border_t_1().border_color(t.border).rounded_tl(px(10.)))
                    .overflow_hidden()
                    .child(content),
            );
        let compose = self.compose.as_ref().map(|(c, _)| {
            let (large, minimized) = (c.read(cx).large, c.read(cx).minimized);
            div()
                .absolute()
                .bottom_0()
                .right(px(24.))
                .w(px(if large { 820. } else { 580. }))
                .max_w(relative(0.94))
                .map(|d| {
                    if minimized {
                        d.h(px(44.)).w(px(300.))
                    } else if large {
                        d.h(relative(0.94))
                    } else {
                        d.h(px(600.)).max_h(relative(0.94))
                    }
                })
                .occlude()
                .bg(t.popover)
                .border_1()
                .border_color(t.border)
                .rounded_t(px(12.))
                .shadow_xl()
                .overflow_hidden()
                .child(c.clone())
        });
        v_flex()
            .size_full()
            .relative()
            .key_context("Liham")
            .bg(t.sidebar)
            .text_color(t.foreground)
            .text_size(px(14.))
            .on_action(cx.listener(|this, _: &NewMail, window, cx| this.write(Draft::default(), window, cx)))
            .on_action(cx.listener(|this, _: &FocusSearch, window, cx| {
                if !this.accounts.is_empty() {
                    this.search.update(cx, |s, cx| s.focus(window, cx));
                }
            }))
            .on_action(cx.listener(|this, _: &Refresh, _, _| this.engine.sync_now()))
            .on_action(cx.listener(|this, _: &OpenSettings, window, cx| this.toggle_settings(window, cx)))
            .child(self.render_top(cx))
            .child(div().flex_1().min_h_0().w_full().relative().child(mailbox).children(compose).children(self.render_toasts(cx)))
    }
}
