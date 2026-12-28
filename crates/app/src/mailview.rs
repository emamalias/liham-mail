//! Shows one rendered mail as a column of tiles, asking only for those in view.

use gpui_kit::*;
use liham_render::{Command, Link, Output, PageId, Renderer, Source, TILE};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

pub struct MailView {
    pub page: PageId,
    renderer: Renderer,
    /// Taken once the width is known.
    source: Option<Source>,
    width: f32,
    scale: f32,
    generation: u64,
    /// Device pixels; 0 until laid out.
    pub height: u32,
    tiles: HashMap<u32, (u64, u32, Arc<RenderImage>)>,
    asked: HashMap<u32, u64>,
    origin: Point<Pixels>,
    pressed: Option<Point<Pixels>>,
    dragged: bool,
    pub link: Option<Link>,
    pub selection: Option<String>,
    pub failed: bool,
    garbage: Vec<Arc<RenderImage>>,
}

pub type Handle = Rc<RefCell<MailView>>;

impl MailView {
    pub fn new(page: PageId, source: Source, renderer: Renderer) -> Handle {
        Rc::new(RefCell::new(MailView {
            page,
            renderer,
            source: Some(source),
            width: 0.,
            scale: 1.,
            generation: 0,
            height: 0,
            tiles: HashMap::new(),
            asked: HashMap::new(),
            origin: Point::default(),
            pressed: None,
            dragged: false,
            link: None,
            selection: None,
            failed: false,
            garbage: vec![],
        }))
    }

    pub fn ready(&self) -> bool {
        self.height > 0
    }

    pub fn waiting(&self) -> bool {
        self.source.is_none() && self.height == 0
    }

    /// Give texture memory back.
    pub fn release(&mut self) -> Vec<Arc<RenderImage>> {
        self.renderer.send(Command::Close { page: self.page });
        self.garbage.extend(self.tiles.drain().map(|t| t.1.2));
        std::mem::take(&mut self.garbage)
    }

    pub fn deselect(&mut self) {
        if self.selection.take().is_some() {
            self.renderer.send(Command::Deselect { page: self.page });
        }
    }

    /// Returns a clicked link and textures that are no longer used.
    pub fn receive(&mut self, o: Output) -> (Option<Link>, Vec<Arc<RenderImage>>) {
        let mut clicked = None;
        match o {
            Output::Ready { generation, height, .. } => {
                self.generation = generation;
                self.height = height;
                self.asked.clear();
            }
            Output::Tile { generation, tile, width, height, pixels, .. } => {
                if let Some(buffer) = image::RgbaImage::from_raw(width, height, pixels) {
                    let image = Arc::new(RenderImage::new(vec![image::Frame::new(buffer)]));
                    if let Some(old) = self.tiles.insert(tile, (generation, height, image)) {
                        self.garbage.push(old.2);
                    }
                }
            }
            Output::Hover { link, .. } => self.link = link,
            Output::Selection { text, .. } => self.selection = text,
            Output::Clicked { link, .. } => clicked = Some(link),
            Output::Failed { .. } => self.failed = true,
        }
        (clicked, std::mem::take(&mut self.garbage))
    }

    fn prepare(&mut self, bounds: Bounds<Pixels>, window: &Window) -> Vec<(Bounds<Pixels>, Arc<RenderImage>)> {
        self.origin = bounds.origin;
        let (width, scale) = (f32::from(bounds.size.width).floor(), window.scale_factor());
        if width < 40. {
            return vec![];
        }
        if let Some(source) = self.source.take() {
            (self.width, self.scale) = (width, scale);
            self.renderer.send(Command::Open { page: self.page, source, width, scale });
            return vec![];
        }
        if (width, scale) != (self.width, self.scale) {
            (self.width, self.scale) = (width, scale);
            self.renderer.send(Command::Resize { page: self.page, width, scale });
        }
        if self.height == 0 {
            return vec![];
        }
        let step = TILE as f32 / scale;
        let mask = window.content_mask().bounds;
        let top = f32::from(mask.top() - bounds.top());
        let bottom = f32::from(mask.bottom() - bounds.top());
        let last = (self.height - 1) / TILE;
        if bottom < 0. || top > self.height as f32 / scale {
            return vec![];
        }
        let first_seen = (top / step).floor().max(0.) as u32;
        let last_seen = ((bottom / step).floor().max(0.) as u32).min(last);
        // One tile ahead each way, so scrolling never waits.
        for tile in first_seen.saturating_sub(1)..=(last_seen + 1).min(last) {
            let fresh = self.tiles.get(&tile).is_some_and(|x| x.0 == self.generation);
            if fresh || self.asked.get(&tile) == Some(&self.generation) {
                continue;
            }
            self.asked.insert(tile, self.generation);
            self.renderer.send(Command::Paint { page: self.page, generation: self.generation, tile });
        }
        let far = |t: u32| t + 4 < first_seen || t > last_seen + 4;
        let old: Vec<u32> = self.tiles.keys().copied().filter(|t| far(*t)).collect();
        for t in old {
            self.asked.remove(&t);
            self.garbage.extend(self.tiles.remove(&t).map(|t| t.2));
        }
        (first_seen..=last_seen)
            .filter_map(|t| {
                let (_, h, image) = self.tiles.get(&t)?;
                let w = image.size(0).width.0 as f32 / scale;
                let origin = point(bounds.left(), bounds.top() + px(t as f32 * step));
                Some((Bounds::new(origin, size(px(w), px(*h as f32 / scale))), image.clone()))
            })
            .collect()
    }

    fn local(&self, p: Point<Pixels>) -> (f32, f32) {
        (f32::from(p.x - self.origin.x), f32::from(p.y - self.origin.y))
    }
}

pub fn element(view: &Handle, window: &Window) -> Stateful<Div> {
    let v = view.borrow();
    let (page, renderer) = (v.page, v.renderer.clone());
    let height = if v.height > 0 { v.height as f32 / window.scale_factor() } else { 1. };
    let cursor = if v.link.is_some() { CursorStyle::PointingHand } else { CursorStyle::IBeam };
    let (paint, down, moved, up) = (view.clone(), view.clone(), view.clone(), view.clone());
    let (r2, r3) = (renderer.clone(), renderer.clone());
    div()
        .id(("mail", page))
        .w_full()
        .h(px(height))
        .cursor(cursor)
        .on_mouse_down(MouseButton::Left, move |e, _, _| {
            let mut v = down.borrow_mut();
            v.pressed = Some(e.position);
            v.dragged = false;
            let (x, y) = v.local(e.position);
            renderer.send(Command::Press { page, x, y });
        })
        .on_mouse_move(move |e, _, _| {
            let mut v = moved.borrow_mut();
            let (x, y) = v.local(e.position);
            match v.pressed {
                Some(from) if e.pressed_button == Some(MouseButton::Left) => {
                    let d = e.position - from;
                    if v.dragged || f32::from(d.x).abs() + f32::from(d.y).abs() > 4. {
                        v.dragged = true;
                        r2.send(Command::Drag { page, x, y });
                    }
                }
                _ => r2.send(Command::Hover { page, x, y }),
            }
        })
        .on_mouse_up(MouseButton::Left, move |e, _, _| {
            let mut v = up.borrow_mut();
            if v.pressed.take().is_some() && !v.dragged {
                let (x, y) = v.local(e.position);
                r3.send(Command::Click { page, x, y });
            }
        })
        .child(
            canvas(
                move |bounds, window, _| paint.borrow_mut().prepare(bounds, window),
                |_, tiles, window, _| {
                    for (bounds, image) in tiles {
                        let _ = window.paint_image(bounds, bounds, Corners::default(), image, 0, false);
                    }
                },
            )
            .size_full(),
        )
}
