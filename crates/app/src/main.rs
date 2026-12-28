extern crate gpui_kit as gpui;

mod app;
mod compose;
mod icons;
mod mailview;
mod reader;
mod setup;
mod sound;
mod theme;
mod util;

use gpui_kit::component::TitleBar;
use gpui_kit::*;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!(
            "Liham, a mail client\n\nUsage: liham [--demo]\n\n  --demo   Open a sample mailbox. Nothing is saved and nothing is sent."
        );
        return;
    }
    let demo = args.iter().any(|a| a == "--demo");
    gpui_kit::application().with_assets(icons::Assets).run(move |cx| {
        gpui_kit::init(cx);
        theme::load_fonts(cx);
        theme::apply(theme::Appearance::System, None, cx);
        app::bind_keys(cx);
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let bounds = Bounds::centered(None, size(px(1360.), px(860.)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(820.), px(520.))),
            app_id: Some("liham".into()),
            titlebar: Some(TitlebarOptions { title: Some("Liham".into()), ..TitleBar::title_bar_options() }),
            ..TitleBar::window_options()
        };
        gpui_kit::open_window(options, cx, move |window, cx| cx.new(|cx| Start::new(demo, window, cx))).detach();
        cx.activate(true);
    });
}

/// The window opens at once. The keyring may first ask for a password, so the
/// mail store is opened meanwhile.
enum Start {
    Opening { slow: bool },
    Failed(String),
    Ready(Entity<app::Mail>),
}

impl Start {
    fn new(demo: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        use liham_engine::Engine;
        let opening = cx.background_spawn(async move { if demo { Engine::demo() } else { Engine::open() } });
        cx.spawn_in(window, async move |this, cx| {
            let opened = opening.await;
            let _ = this.update_in(cx, |this, window, cx| {
                *this = match opened {
                    Ok((engine, events)) => Start::Ready(cx.new(|cx| app::Mail::new(engine, events, window, cx))),
                    Err(e) => Start::Failed(format!("{e:#}")),
                };
                cx.notify();
            });
        })
        .detach();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(700)).await;
            let _ = this.update(cx, |this, cx| {
                if let Start::Opening { slow } = this {
                    *slow = true;
                    cx.notify();
                }
            });
        })
        .detach();
        Start::Opening { slow: false }
    }
}

impl Render for Start {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{ActiveTheme as _, v_flex};
        let t = cx.theme();
        let (title, text) = match self {
            Start::Ready(mail) => return mail.clone().into_any_element(),
            Start::Opening { slow: false } => return div().size_full().bg(t.sidebar).into_any_element(),
            Start::Opening { .. } => (
                "Opening your mail",
                "Waiting for the system keyring. If it asks for a password, that is the one that unlocks your mail on this computer."
                    .to_string(),
            ),
            Start::Failed(why) => ("Liham can't open your mail", why.clone()),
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
