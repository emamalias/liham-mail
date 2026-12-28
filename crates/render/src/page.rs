use crate::net::MailNet;
use crate::tables;
use crate::tint::Tint;
use crate::{Command, Link, Look, Output, PageId, Rgb, Source, TILE};
use anyrender::ImageRenderer;
use anyrender_vello_cpu::VelloCpuImageRenderer;
use blitz_dom::{BaseDocument, DocumentConfig, FontContext, NodeId};
use blitz_html::HtmlDocument;
use blitz_traits::shell::{ColorScheme, Viewport};
use fontique::{FontInfoOverride, GenericFamily};
use futures::channel::mpsc::UnboundedSender;
use linebender_resource_handle::Blob;
use std::sync::Arc;
use std::sync::mpsc::Sender;

/// Costly things that every page can use.
pub struct Shared {
    fonts: FontContext,
    painter: Option<(u32, u32, VelloCpuImageRenderer)>,
}

impl Shared {
    pub fn new() -> Shared {
        let mut fonts = FontContext::default();
        let mut ours = None;
        for f in crate::FONTS {
            let added = fonts.collection.register_fonts(Blob::new(Arc::new(f)), None);
            ours = ours.or(added.first().map(|f| f.0));
        }
        stand_in(&mut fonts, GenericFamily::Serif, &["Georgia", "Times New Roman", "Times"]);
        stand_in(&mut fonts, GenericFamily::SansSerif, &["Arial", "Helvetica", "Helvetica Neue"]);
        stand_in(&mut fonts, GenericFamily::Monospace, &["Courier New", "Courier"]);
        // Mail often asks only for a company's own font. Blitz then falls back
        // to serif, as browsers do; our own font reads better.
        fonts.collection.set_generic_families(GenericFamily::Serif, ours.into_iter());
        Shared { fonts, painter: None }
    }
}

/// Common names that aren't installed show in this computer's own equivalent.
fn stand_in(fonts: &mut FontContext, generic: GenericFamily, names: &[&str]) {
    let Some(id) = fonts.collection.generic_families(generic).next() else { return };
    let Some(family) = fonts.collection.family(id) else { return };
    let files: Vec<_> = family.fonts().iter().filter_map(|f| f.load(Some(&mut fonts.source_cache))).collect();
    for name in names {
        if fonts.collection.family_id(name).is_some() {
            continue;
        }
        for file in &files {
            let named = FontInfoOverride { family_name: Some(name), ..Default::default() };
            fonts.collection.register_fonts(file.clone(), Some(named));
        }
    }
}

pub struct Page {
    id: PageId,
    doc: BaseDocument,
    background: Rgb,
    selection: Rgb,
    padding: f32,
    width: f32,
    scale: f32,
    /// Below 1 when mail with a fixed width had to be shrunk to fit.
    zoom: f32,
    /// Painted height in device pixels.
    height: u32,
    generation: u64,
    hovered: Option<NodeId>,
    selecting: bool,
    /// Boxes added to complete tables, and the width in CSS pixels they are for.
    table_boxes: Vec<NodeId>,
    boxed_at: f32,
}

fn css(l: &Look, font: &str) -> String {
    let c = |c: Rgb| format!("#{:02x}{:02x}{:02x}", c.0, c.1, c.2);
    let fold = if l.fold_quotes {
        ".gmail_quote,.gmail_quote_container,.yahoo_quoted,.moz-cite-prefix,blockquote[type=cite],.quoted{display:none}"
    } else {
        ""
    };
    format!(
        "html{{background:{bg};color:{fg};font-family:'{font}',system-ui,sans-serif;font-size:15px;line-height:1.55}}\
         body{{margin:0;padding:{pad}px;overflow-wrap:anywhere}}a{{color:{link}}}img{{max-width:100%}}\
         pre{{white-space:pre-wrap}}.plain{{white-space:pre-wrap}}.quoted{{color:{q}}}{fold}",
        bg = c(l.background),
        fg = c(l.text),
        link = c(l.link),
        q = c(l.quote),
        pad = l.padding,
    )
}

impl Page {
    pub fn new(id: PageId, s: Source, width: f32, scale: f32, shared: &mut Shared, wake: &Sender<Command>) -> Page {
        let html = format!("<!DOCTYPE html><html><head><style>{}</style></head><body>{}</body></html>", css(&s.look, &s.font), s.html);
        let net = MailNet {
            page: id,
            inline: s.inline.into_iter().map(|(k, v)| (k.to_ascii_lowercase(), v)).collect(),
            fetch: s.fetch,
            wake: wake.clone(),
        };
        let doc = HtmlDocument::from_html(
            &html,
            DocumentConfig {
                viewport: Some(viewport(width, scale, 1.0)),
                net_provider: Some(Arc::new(net)),
                font_ctx: Some(shared.fonts.clone()),
                ..Default::default()
            },
        );
        Page {
            id,
            doc: doc.into_inner(),
            background: s.look.background,
            selection: s.look.selection,
            padding: s.look.padding as f32,
            width,
            scale,
            zoom: 1.0,
            height: 0,
            generation: 0,
            hovered: None,
            selecting: false,
            table_boxes: vec![],
            boxed_at: 0.0,
        }
    }

    pub fn layout(&mut self, out: &UnboundedSender<Output>) {
        self.doc.handle_messages();
        self.zoom = 1.0;
        self.resolve();
        let wide = self.content_width();
        if wide > self.width + 1.0 {
            // Overflow stops at the content; leave the same margin on its right.
            self.zoom = (self.width / (wide + 2.0 * self.padding)).max(0.4);
            self.resolve();
        }
        let root = self.doc.root_element();
        // Overflow is kept in device pixels, layout in CSS pixels.
        let css_height = root.final_layout().size.height.max(root.scrollable_overflow().y1 as f32 / (self.scale * self.zoom));
        // A sender can claim any height; this is about 200 screens.
        self.height = (css_height * self.zoom * self.scale).ceil().clamp(1.0, 400_000.0) as u32;
        self.changed(out);
    }

    fn resolve(&mut self) {
        self.doc.set_viewport(viewport(self.width, self.scale, self.zoom));
        // The sender's media queries can give another width other gaps.
        let css_width = self.width / self.zoom;
        let stale = css_width != self.boxed_at;
        if stale && !self.table_boxes.is_empty() {
            tables::remove(&mut self.doc, std::mem::take(&mut self.table_boxes));
            self.rebuild();
        } else {
            self.doc.resolve_frame(Default::default());
        }
        if stale {
            self.table_boxes = tables::fill(&mut self.doc);
            self.boxed_at = css_width;
            if !self.table_boxes.is_empty() {
                self.rebuild();
            }
        }
        // Pictures inside the message were delivered during the first pass.
        self.doc.handle_messages();
        self.doc.resolve_frame(Default::default());
    }

    /// Lays out every box again, needed after boxes were added or removed.
    fn rebuild(&mut self) {
        let incremental = self.doc.incremental_layout();
        self.doc.set_incremental_layout(false);
        self.doc.resolve_frame(Default::default());
        self.doc.set_incremental_layout(incremental);
    }

    fn content_width(&self) -> f32 {
        let root = self.doc.root_element();
        let mut w = root.scrollable_overflow().x1 as f32;
        for id in &root.children {
            if let Some(n) = self.doc.get_node(*id) {
                w = w.max(n.scrollable_overflow().x1 as f32);
            }
        }
        w / (self.scale * self.zoom)
    }

    fn changed(&mut self, out: &UnboundedSender<Output>) {
        self.generation += 1;
        let _ = out.unbounded_send(Output::Ready {
            page: self.id,
            generation: self.generation,
            width: self.device_width(),
            height: self.height,
        });
    }

    fn device_width(&self) -> u32 {
        (self.width * self.scale).round().clamp(1.0, 16_000.0) as u32
    }

    pub fn handle(&mut self, c: Command, shared: &mut Shared, out: &UnboundedSender<Output>) {
        let page = self.id;
        match c {
            Command::Resize { width, scale, .. } => {
                if (width, scale) != (self.width, self.scale) {
                    (self.width, self.scale) = (width, scale);
                    self.layout(out);
                }
            }
            Command::PictureReady { .. } => self.layout(out),
            Command::Paint { generation, tile, .. } => {
                if generation == self.generation
                    && let Some((height, pixels)) = self.paint(tile, shared)
                {
                    let _ = out.unbounded_send(Output::Tile { page, generation, tile, width: self.device_width(), height, pixels });
                }
            }
            Command::Hover { x, y, .. } => {
                let link = self.link_at(x, y);
                let id = link.as_ref().map(|l| l.0);
                if id != self.hovered {
                    self.hovered = id;
                    let _ = out.unbounded_send(Output::Hover { page, link: link.map(|l| l.1) });
                }
            }
            Command::Press { x, y, .. } => {
                let had = self.doc.has_text_selection();
                let (x, y) = self.to_doc(x, y);
                self.selecting = false;
                self.doc.clear_text_selection();
                if let Some((node, at)) = self.doc.find_text_position(x, y) {
                    self.doc.set_text_selection(node, at, node, at);
                    self.selecting = true;
                }
                if had {
                    self.selection_changed(out);
                }
            }
            Command::Drag { x, y, .. } => {
                let (x, y) = self.to_doc(x, y);
                if self.selecting && self.doc.extend_text_selection_to_point(x, y) {
                    self.selection_changed(out);
                }
            }
            Command::Click { x, y, .. } => {
                if let Some((_, link)) = self.link_at(x, y) {
                    let _ = out.unbounded_send(Output::Clicked { page, link });
                }
            }
            Command::Deselect { .. } => {
                if self.doc.has_text_selection() {
                    self.doc.clear_text_selection();
                    self.selection_changed(out);
                }
            }
            Command::Open { .. } | Command::Close { .. } => {}
        }
    }

    fn selection_changed(&mut self, out: &UnboundedSender<Output>) {
        let _ = out.unbounded_send(Output::Selection { page: self.id, text: self.doc.get_selected_text() });
        self.changed(out);
    }

    fn to_doc(&self, x: f32, y: f32) -> (f32, f32) {
        (x / self.zoom, y / self.zoom)
    }

    fn link_at(&self, x: f32, y: f32) -> Option<(NodeId, Link)> {
        let (x, y) = self.to_doc(x, y);
        let mut at = Some(self.doc.hit(x, y)?.node_id);
        while let Some(id) = at {
            let n = self.doc.get_node(id)?;
            if let Some(e) = n.element_data()
                && &*e.name.local == "a"
                && let Some(href) = e.attrs().iter().find(|a| &*a.name.local == "href")
            {
                return Some((id, Link { href: href.value.to_string(), text: n.text_content().trim().to_string() }));
            }
            at = n.parent;
        }
        None
    }

    fn paint(&mut self, tile: u32, shared: &mut Shared) -> Option<(u32, Vec<u8>)> {
        let top = tile.checked_mul(TILE)?;
        let height = self.height.checked_sub(top)?.min(TILE);
        if height == 0 {
            return None;
        }
        let width = self.device_width();
        if shared.painter.as_ref().is_none_or(|p| (p.0, p.1) != (width, height)) {
            shared.painter = Some((width, height, VelloCpuImageRenderer::new(width, height)));
        }
        let painter = &mut shared.painter.as_mut()?.2;
        painter.reset();
        let css_scale = (self.scale * self.zoom) as f64;
        self.doc.set_viewport_scroll(blitz_dom::Point { x: 0.0, y: top as f64 / css_scale });
        let mut px = Vec::new();
        let selection = self.selection;
        painter.render_to_vec(
            |scene| blitz_paint::paint_scene(&mut Tint { scene, selection }, &mut self.doc, 1.0, width, height, 0, 0),
            &mut px,
        );
        self.doc.set_viewport_scroll(blitz_dom::Point { x: 0.0, y: 0.0 });
        // Premultiplied RGBA over our background, to opaque BGRA.
        let Rgb(r, g, b) = self.background;
        for p in px.as_chunks_mut::<4>().0 {
            let over = |c: u8, bg: u8| (c as u32 + bg as u32 * (255 - p[3]) as u32 / 255).min(255) as u8;
            let v = [over(p[2], b), over(p[1], g), over(p[0], r), 255];
            p.copy_from_slice(&v);
        }
        Some((height, px))
    }
}

fn viewport(width: f32, scale: f32, zoom: f32) -> Viewport {
    let mut v = Viewport::new((width * scale).round().max(1.0) as u32, (TILE as f32).round() as u32, scale, ColorScheme::Light);
    v.zoom = zoom;
    v
}
