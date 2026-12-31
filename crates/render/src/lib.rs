//! Turns sanitised HTML mail into pixels on a thread of its own.
//!
//! There is no script engine here and no network: pictures come from the
//! message itself or, once the reader agrees, through a callback. Mail is laid
//! out once and painted in tiles, so a newsletter of any length scrolls as
//! cheaply as a short note.

mod net;
mod page;
mod preview;
mod tables;
mod tint;

use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use std::collections::{HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, mpsc};

pub use preview::{Preview, preview, preview_bytes};

pub type PageId = u64;
/// Fetches a picture and passes its bytes on, or None when it can't.
pub type Fetch = Arc<dyn Fn(String, Box<dyn FnOnce(Option<Vec<u8>>) + Send>) + Send + Sync>;

/// Inter, so text has the same shape and weights on every computer.
pub const FONTS: [&[u8]; 5] = [
    include_bytes!("../fonts/Inter-Regular.otf"),
    include_bytes!("../fonts/Inter-Medium.otf"),
    include_bytes!("../fonts/Inter-SemiBold.otf"),
    include_bytes!("../fonts/Inter-Bold.otf"),
    include_bytes!("../fonts/Inter-Italic.otf"),
];

/// Height of one tile in device pixels.
pub const TILE: u32 = 768;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rgb(pub u8, pub u8, pub u8);

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Look {
    pub text: Rgb,
    pub background: Rgb,
    pub link: Rgb,
    pub quote: Rgb,
    /// Behind selected text.
    pub selection: Rgb,
    /// Space around the content, in logical pixels.
    pub padding: u32,
    /// Hide quoted earlier mail.
    pub fold_quotes: bool,
}

pub struct Source {
    pub html: String,
    /// Pictures inside the message, by content id.
    pub inline: Vec<(String, Vec<u8>)>,
    pub look: Look,
    /// Family for mail that doesn't choose one.
    pub font: String,
    /// Present only when remote pictures were allowed.
    pub fetch: Option<Fetch>,
}

pub enum Command {
    Open {
        page: PageId,
        source: Source,
        width: f32,
        scale: f32,
    },
    Resize {
        page: PageId,
        width: f32,
        scale: f32,
    },
    Paint {
        page: PageId,
        generation: u64,
        tile: u32,
    },
    Hover {
        page: PageId,
        x: f32,
        y: f32,
    },
    /// Start selecting text.
    Press {
        page: PageId,
        x: f32,
        y: f32,
    },
    Drag {
        page: PageId,
        x: f32,
        y: f32,
    },
    /// A click that was not a drag; answers with the link under it.
    Click {
        page: PageId,
        x: f32,
        y: f32,
    },
    Deselect {
        page: PageId,
    },
    Close {
        page: PageId,
    },
    PictureReady {
        page: PageId,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub href: String,
    pub text: String,
}

#[derive(Debug)]
pub enum Output {
    /// Layout or content changed: ask again for the tiles on screen. Older
    /// tiles may stay up until their replacement arrives.
    Ready {
        page: PageId,
        generation: u64,
        width: u32,
        height: u32,
    },
    /// Opaque BGRA pixels.
    Tile {
        page: PageId,
        generation: u64,
        tile: u32,
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
    Hover {
        page: PageId,
        link: Option<Link>,
    },
    Selection {
        page: PageId,
        text: Option<String>,
    },
    Clicked {
        page: PageId,
        link: Link,
    },
    /// This mail can't be drawn; show its text instead.
    Failed {
        page: PageId,
    },
}

#[derive(Clone)]
pub struct Renderer {
    tx: mpsc::Sender<Command>,
}

impl Renderer {
    pub fn start() -> (Renderer, UnboundedReceiver<Output>) {
        let (tx, rx) = mpsc::channel();
        let (out, events) = unbounded();
        let wake = tx.clone();
        std::thread::Builder::new()
            .name("liham-render".into())
            // Deeply nested tables recurse during layout.
            .stack_size(64 * 1024 * 1024)
            .spawn(move || run(rx, wake, out))
            .expect("couldn't start the mail renderer");
        (Renderer { tx }, events)
    }

    pub fn send(&self, c: Command) {
        let _ = self.tx.send(c);
    }
}

fn run(rx: mpsc::Receiver<Command>, wake: mpsc::Sender<Command>, out: UnboundedSender<Output>) {
    let mut pages: HashMap<PageId, page::Page> = HashMap::new();
    let mut shared = page::Shared::new();
    let mut queue = VecDeque::new();
    loop {
        if queue.is_empty() {
            match rx.recv() {
                Ok(c) => queue.push_back(c),
                Err(_) => return,
            }
        }
        queue.extend(rx.try_iter());
        let Some(c) = queue.pop_front() else { continue };
        // Pointer moves pile up faster than they matter; keep the latest.
        let superseded = match (&c, queue.front()) {
            (Command::Hover { page: a, .. }, Some(Command::Hover { page: b, .. }))
            | (Command::Drag { page: a, .. }, Some(Command::Drag { page: b, .. }))
            | (Command::Resize { page: a, .. }, Some(Command::Resize { page: b, .. }))
            | (Command::PictureReady { page: a }, Some(Command::PictureReady { page: b })) => a == b,
            _ => false,
        };
        if superseded {
            continue;
        }
        let id = match &c {
            Command::Open { page, .. }
            | Command::Resize { page, .. }
            | Command::Paint { page, .. }
            | Command::Hover { page, .. }
            | Command::Press { page, .. }
            | Command::Drag { page, .. }
            | Command::Click { page, .. }
            | Command::Deselect { page }
            | Command::Close { page }
            | Command::PictureReady { page } => *page,
        };
        // Strange mail may trip up the layout engine. That costs this one
        // message its formatting, never the app.
        let ok = catch_unwind(AssertUnwindSafe(|| match c {
            Command::Open { source, width, scale, .. } => {
                pages.remove(&id);
                let mut p = page::Page::new(id, source, width, scale, &mut shared, &wake);
                p.layout(&out);
                pages.insert(id, p);
            }
            Command::Close { .. } => {
                pages.remove(&id);
            }
            c => {
                if let Some(p) = pages.get_mut(&id) {
                    p.handle(c, &mut shared, &out);
                }
            }
        }));
        if ok.is_err() {
            // Dropping a half-updated document could panic again.
            if let Some(p) = pages.remove(&id) {
                std::mem::forget(p);
            }
            shared = page::Shared::new();
            let _ = out.unbounded_send(Output::Failed { page: id });
        }
    }
}

#[cfg(test)]
mod tests;
