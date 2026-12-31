//! The card over an attachment: to notice the wrong file before it is sent, and
//! to look at a received one without saving it.

use crate::util;
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use liham_engine::{Attachment, Engine, MessageId};
use liham_render::Preview;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const WIDTH: f32 = 300.;
const HEIGHT: f32 = 340.;

/// Files of a forwarded email wait in a folder with this name.
pub const FORWARDED: &str = "liham-forward";

enum Content {
    Loading,
    Picture(Arc<RenderImage>, Option<usize>),
    Text(SharedString),
    Note(&'static str),
}

enum From {
    Disk(PathBuf),
    /// Drawn from the message itself; nothing is written to disk.
    Mail(Arc<Engine>, MessageId, Attachment),
}

pub struct FilePreview {
    from: From,
    /// Size and time of the file that `content` shows.
    seen: Option<(u64, Option<SystemTime>)>,
    content: Content,
    loading: Option<Task<()>>,
}

impl FilePreview {
    pub fn on_disk(path: PathBuf, cx: &mut Context<Self>) -> Self {
        Self::new(From::Disk(path), cx)
    }

    pub fn in_mail(engine: Arc<Engine>, id: MessageId, file: Attachment, cx: &mut Context<Self>) -> Self {
        Self::new(From::Mail(engine, id, file), cx)
    }

    fn new(from: From, cx: &mut Context<Self>) -> Self {
        cx.on_release(|this, cx| this.replace(Content::Loading, cx)).detach();
        FilePreview { from, seen: None, content: Content::Loading, loading: None }
    }

    fn replace(&mut self, content: Content, cx: &mut App) {
        if let Content::Picture(old, _) = std::mem::replace(&mut self.content, content) {
            cx.drop_image(old, None);
        }
    }

    /// A file on disk is read when it is sent, so show how it is now.
    pub fn refresh(&mut self, scale: f32, cx: &mut Context<Self>) {
        let now = match &self.from {
            From::Disk(path) => std::fs::metadata(path).ok().map(|m| (m.len(), m.modified().ok())),
            From::Mail(_, _, file) => Some((file.size as u64, None)),
        };
        if now.is_some() && now == self.seen {
            return;
        }
        self.seen = now;
        self.replace(Content::Loading, cx);
        let (width, height) = ((WIDTH * scale) as u32, (HEIGHT * scale) as u32);
        let drawing = match &self.from {
            From::Disk(path) => {
                let path = path.clone();
                cx.background_spawn(async move { liham_render::preview(&path, width, height).ok() })
            }
            From::Mail(engine, id, file) => {
                let data = engine.attachment(*id, file.index);
                cx.background_spawn(async move { Some(liham_render::preview_bytes(&data.await.ok()?, width, height)) })
            }
        };
        self.loading = Some(cx.spawn(async move |this, cx| {
            let drawn = drawing.await;
            let _ = this.update(cx, |this, cx| {
                let content = match drawn {
                    Some(Preview::Picture { width, height, pixels, pages }) => match image::RgbaImage::from_raw(width, height, pixels) {
                        Some(buffer) => Content::Picture(Arc::new(RenderImage::new(vec![image::Frame::new(buffer)])), pages),
                        None => Content::Note("No preview for this file"),
                    },
                    Some(Preview::Text(t)) => Content::Text(opening(&t).into()),
                    Some(Preview::Locked) => Content::Note("This PDF needs a password to open"),
                    Some(Preview::Empty) => Content::Note("This file is empty"),
                    Some(Preview::Unknown) => Content::Note("No preview for this file"),
                    None => Content::Note(match this.from {
                        From::Disk(_) => "This file can't be read. It may have been moved or deleted.",
                        From::Mail(..) => "This file can't be read from the email.",
                    }),
                };
                this.replace(content, cx);
                cx.notify();
            });
        }));
    }
}

/// The first lines, each short enough for the card.
fn opening(text: &str) -> String {
    text.trim_start_matches('\n')
        .lines()
        .take(18)
        .map(|l| l.replace('\t', "    ").chars().take(80).collect())
        .collect::<Vec<String>>()
        .join("\n")
}

/// The folder, with the home directory as ~.
fn place(path: &Path, home: Option<&Path>) -> String {
    let dir = path.parent().unwrap_or(path);
    if dir.parent().is_some_and(|d| d.ends_with(FORWARDED)) {
        return "From the email you are forwarding".into();
    }
    match home.and_then(|h| dir.strip_prefix(h).ok()) {
        Some(rest) if rest.as_os_str().is_empty() => "~".into(),
        Some(rest) => format!("~/{}", rest.display()),
        None => dir.display().to_string(),
    }
}

impl Render for FilePreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = cx.theme().clone();
        let (name, hint) = match &self.from {
            From::Disk(p) => (p.file_name().unwrap_or_default().to_string_lossy().to_string(), place(p, std::env::home_dir().as_deref())),
            From::Mail(_, _, file) => (file.name.clone(), "Click to save".into()),
        };
        let mut facts = vec![];
        if let Content::Picture(_, Some(pages)) = self.content {
            facts.push(if pages == 1 { "1 page".into() } else { format!("{pages} pages") });
        }
        if let Some((bytes, changed)) = self.seen {
            facts.push(util::size(bytes as usize));
            if let Some(at) = changed.and_then(|c| c.duration_since(SystemTime::UNIX_EPOCH).ok()) {
                let date = util::long_date(at.as_secs() as i64);
                // Without the day of the week it fits on one line.
                facts.push(format!("changed {}", date.split_once(' ').map_or(date.as_str(), |d| d.1)));
            }
        }
        let note = |s: &'static str| div().w_full().px_4().py_6().text_center().text_color(t.muted_foreground).child(s).into_any_element();
        let scale = window.scale_factor();
        let content = match &self.content {
            Content::Loading => note("Opening…"),
            Content::Note(s) => note(s),
            Content::Text(s) => div()
                .w_full()
                .p_3()
                .max_h(px(HEIGHT))
                .overflow_hidden()
                .text_size(px(11.))
                .line_height(px(16.))
                .whitespace_nowrap()
                .child(s.clone())
                .into_any_element(),
            Content::Picture(image, _) => {
                let size = image.size(0);
                img(image.clone()).w(px(size.width.0 as f32 / scale)).h(px(size.height.0 as f32 / scale)).into_any_element()
            }
        };
        v_flex()
            .w(px(WIDTH + 2.))
            .rounded(t.radius)
            .border_1()
            .border_color(t.border)
            .bg(t.sidebar)
            .text_color(t.foreground)
            .text_size(px(13.))
            .shadow_lg()
            .overflow_hidden()
            .child(div().w_full().flex().justify_center().overflow_hidden().bg(t.muted).child(content))
            .child(
                v_flex()
                    .p_3()
                    .gap_1()
                    .border_t_1()
                    .border_color(t.border)
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                    .when(!facts.is_empty(), |d| d.child(div().text_size(px(12.)).text_color(t.muted_foreground).child(facts.join(" · "))))
                    .child(div().text_size(px(12.)).text_color(t.muted_foreground).child(hint)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn says_where_a_file_is() {
        let home = Some(Path::new("/home/me"));
        assert_eq!(place(Path::new("/home/me/a.pdf"), home), "~");
        assert_eq!(place(Path::new("/home/me/Work/a.pdf"), home), "~/Work");
        assert_eq!(place(Path::new("/mnt/a.pdf"), home), "/mnt");
        assert_eq!(place(Path::new("/run/user/1/liham-forward/17/a.pdf"), home), "From the email you are forwarding");
    }

    #[test]
    fn text_is_cut_to_the_card() {
        let long = format!("\n\n{}\n{}", "é".repeat(200), "x\n".repeat(50));
        let cut = opening(&long);
        assert_eq!(cut.lines().count(), 18);
        assert_eq!(cut.lines().next().unwrap().chars().count(), 80);
    }
}
