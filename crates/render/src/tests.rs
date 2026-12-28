use super::*;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

const LOOK: Look = Look {
    text: Rgb(20, 20, 20),
    background: Rgb(255, 255, 255),
    link: Rgb(0, 90, 220),
    quote: Rgb(90, 90, 90),
    selection: Rgb(10, 80, 40),
    padding: 0,
    fold_quotes: false,
};

fn source(html: &str) -> Source {
    Source { html: html.into(), inline: vec![], look: LOOK, font: "sans-serif".into(), fetch: None }
}

struct T(Renderer, UnboundedReceiver<Output>);

impl T {
    fn open(s: Source) -> T {
        let (r, out) = Renderer::start();
        r.send(Command::Open { page: 1, source: s, width: 400.0, scale: 1.0 });
        T(r, out)
    }
    fn next<R>(&mut self, f: impl Fn(Output) -> Option<R>) -> R {
        futures::executor::block_on(async {
            use futures::StreamExt;
            loop {
                if let Some(r) = f(self.1.next().await.expect("renderer stopped")) {
                    return r;
                }
            }
        })
    }
    fn ready(&mut self) -> (u64, u32) {
        self.next(|o| match o {
            Output::Ready { generation, height, .. } => Some((generation, height)),
            Output::Failed { .. } => panic!("failed"),
            _ => None,
        })
    }
    /// (width, pixels as BGRA)
    fn tile(&mut self, tile: u32) -> (u32, Vec<u8>) {
        // Picture arrivals may still be raising the generation.
        let mut g = self.ready().0;
        loop {
            self.0.send(Command::Paint { page: 1, generation: g, tile });
            self.0.send(Command::Click { page: 1, x: -1.0, y: -1.0 });
            std::thread::sleep(std::time::Duration::from_millis(60));
            let mut newer = None;
            while let Ok(o) = self.1.try_recv() {
                match o {
                    Output::Tile { width, pixels, .. } => return (width, pixels),
                    Output::Ready { generation, .. } => newer = Some(generation),
                    _ => {}
                }
            }
            g = newer.unwrap_or(g);
        }
    }
}

fn at(t: &(u32, Vec<u8>), x: u32, y: u32) -> (u8, u8, u8) {
    let i = ((y * t.0 + x) * 4) as usize;
    (t.1[i + 2], t.1[i + 1], t.1[i])
}

fn red_png() -> Vec<u8> {
    let mut v = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(8, 8, image::Rgb([255, 0, 0])).write_to(&mut v, image::ImageFormat::Png).unwrap();
    v.into_inner()
}

#[test]
fn paints_the_right_part_of_long_mail() {
    let mut t = T::open(source("<div style='height:768px;background:#00ff00'></div><div style='height:100px;background:#0000ff'>x</div>"));
    let second = t.tile(1);
    assert_eq!(at(&second, 200, 5), (0, 0, 255));
    assert_eq!(second.1.len(), 400 * 100 * 4);
}

#[test]
fn wide_mail_is_shrunk_to_fit() {
    let mut t = T::open(source(
        "<table width='800' cellpadding='0' cellspacing='0'><tr><td bgcolor='#ff0000' style='height:200px'></td></tr></table>",
    ));
    let (_, height) = t.ready();
    assert!((95..=110).contains(&height), "{height}");
}

#[test]
fn sizes_follow_the_screen_scale() {
    let (r, out) = Renderer::start();
    let mut t = T(r, out);
    for (page, html, want) in [
        (1, "<div style='height:300px'>text</div>", 600),
        (2, "<table width='800' cellpadding='0' cellspacing='0'><tr><td style='height:200px'></td></tr></table>", 200),
    ] {
        t.0.send(Command::Open { page, source: source(html), width: 400.0, scale: 2.0 });
        let (_, height) = t.ready();
        assert!((want..want + 20).contains(&height), "{height} for {want}");
    }
}

#[test]
fn a_missing_font_falls_back_to_ours() {
    let draw = |font: &str| T::open(source(&format!("<p style=\"font-family:{font}\">Stay logged in</p>"))).tile(0).1;
    let ours = draw("Inter");
    assert!(draw("NoSuchFont") == ours);
    assert!(draw("monospace") != ours);
}

#[test]
fn links_and_selection() {
    let mut t = T::open(source("<p style='margin:0'><a href='https://a.test/x'>Open the report</a></p>"));
    t.ready();
    t.0.send(Command::Click { page: 1, x: 20.0, y: 10.0 });
    let link = t.next(|o| if let Output::Clicked { link, .. } = o { Some(link) } else { None });
    assert_eq!(link, Link { href: "https://a.test/x".into(), text: "Open the report".into() });
    t.0.send(Command::Press { page: 1, x: 0.5, y: 10.0 });
    t.0.send(Command::Drag { page: 1, x: 90.0, y: 10.0 });
    let text = t.next(|o| if let Output::Selection { text, .. } = o { Some(text) } else { None }).unwrap();
    assert!(text.starts_with("Open the"), "{text}");
    // Marked in the colour that suits the page, not Blitz's own.
    let tile = t.tile(0);
    assert!((0..20).any(|y| at(&tile, 2, y) == (10, 80, 40)));
    t.0.send(Command::Deselect { page: 1 });
    assert!(t.next(|o| if let Output::Selection { text, .. } = o { Some(text) } else { None }).is_none());
}

#[test]
fn remote_pictures_wait_for_permission() {
    let html = "<img src='https://x.test/a.png' width='50' height='50' style='display:block'><div style=\"background:url('https://x.test/b.png');height:9px\"></div>";
    let mut t = T::open(source(html));
    assert_eq!(at(&t.tile(0), 25, 25), (255, 255, 255));

    let asked: Arc<Mutex<Vec<String>>> = Default::default();
    let log = asked.clone();
    let mut s = source(html);
    s.fetch = Some(Arc::new(move |url, done| {
        log.lock().unwrap().push(url);
        std::thread::spawn(move || done(Some(red_png())));
    }));
    let mut t = T::open(s);
    std::thread::sleep(std::time::Duration::from_millis(200));
    assert_eq!(at(&t.tile(0), 25, 25), (255, 0, 0));
    assert!(asked.lock().unwrap().contains(&"https://x.test/a.png".to_string()));
}

#[test]
fn pictures_inside_the_message_show_and_everything_else_is_refused() {
    let hits = Arc::new(AtomicUsize::new(0));
    let mut s = source("<img src='cid:Logo@x' width='50' height='50' style='display:block'><img src='file:///etc/passwd'>");
    s.inline = vec![("logo@x".into(), red_png())];
    let h = hits.clone();
    s.fetch = Some(Arc::new(move |_, done| {
        h.fetch_add(1, Ordering::SeqCst);
        done(None)
    }));
    let mut t = T::open(s);
    assert_eq!(at(&t.tile(0), 25, 25), (255, 0, 0));
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}

#[test]
fn hostile_nesting_does_not_take_the_app_down() {
    let mut t = T::open(source(&"<div>".repeat(3000)));
    t.next(|o| matches!(o, Output::Ready { .. } | Output::Failed { .. }).then_some(()));
    // Whatever happened, the next message still opens.
    t.0.send(Command::Open { page: 2, source: source("<p>fine</p>"), width: 400.0, scale: 1.0 });
    t.next(|o| matches!(o, Output::Ready { page: 2, .. }).then_some(()));
}

#[test]
fn tables_with_missing_parts_still_show() {
    let text = "<p>Hi there</p><p>Thanks</p>";
    let whole = T::open(source(text)).ready().1;
    for html in [
        "<table><tr><td style='display:block'>TEXT</td></tr></table>",
        "<table><tr><td>&nbsp;</td><td style='display:block;margin:0 auto;max-width:300px'>TEXT</td><td>&nbsp;</td></tr></table>",
        "<table><tr style='display:block'><td>TEXT</td></tr></table>",
        "<table><tbody style='display:block'><tr><td>TEXT</td></tr></tbody></table>",
        "<table style='display:block'><tr><td>TEXT</td></tr></table>",
        "<table><tr><td style='float:left'>TEXT</td></tr></table>",
        "<div style='display:table'>TEXT</div>",
        "<div style='display:inline-table'>TEXT</div>",
        "<div style='display:table'><div style='display:table-cell'>TEXT</div></div>",
    ] {
        let height = T::open(source(&html.replace("TEXT", text))).ready().1;
        assert!(height >= whole, "{height} < {whole}: {html}");
    }
    let hidden = T::open(source("<table><tr><td>a</td><td style='display:none'><p>b</p><p>c</p><p>d</p></td></tr></table>")).ready().1;
    assert!(hidden < 40, "{hidden}");
}

#[test]
fn columns_stack_only_while_the_window_is_narrow() {
    let cell = |c: &str| format!("<td class='c' bgcolor='{c}' style='height:50px;width:50%;padding:0'></td>");
    let html = format!(
        "<style>@media (max-width:300px){{.c{{display:block;width:100%!important}}}}</style>\
         <table width='100%' cellspacing='0'><tr>{}{}</tr></table>",
        cell("#ff0000"),
        cell("#0000ff")
    );
    let mut t = T::open(source(&html));
    assert_eq!(t.ready().1, 50);
    for (width, height) in [(200.0, 100), (400.0, 50), (250.0, 100), (400.0, 50)] {
        t.0.send(Command::Resize { page: 1, width, scale: 1.0 });
        assert_eq!(t.ready().1, height, "at {width}");
    }
    t.0.send(Command::Resize { page: 1, width: 200.0, scale: 1.0 });
    let tile = t.tile(0);
    assert_eq!((at(&tile, 100, 25), at(&tile, 100, 75)), ((255, 0, 0), (0, 0, 255)));
}
