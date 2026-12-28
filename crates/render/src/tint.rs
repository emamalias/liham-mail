//! Blitz always marks selected text in one light blue, which hides light text
//! on a dark page. This passes everything on, with that colour swapped.

use crate::Rgb;
use anyrender::*;
use kurbo::{Affine, Shape, Stroke, Vec2};
use peniko::{BlendMode, Color, Fill, FontData, StyleRef};
use std::sync::Arc;

const BLITZ: Color = Color::from_rgb8(180, 213, 255);

pub struct Tint<'s, S> {
    pub scene: &'s mut S,
    pub selection: Rgb,
}

impl<S: PaintScene> RenderContext for Tint<'_, S> {}

impl<S: PaintScene> PaintScene for Tint<'_, S> {
    fn reset(&mut self) {
        self.scene.reset()
    }

    fn push_layer(
        &mut self,
        fill: Fill,
        blend: impl Into<BlendMode>,
        alpha: f32,
        transform: Affine,
        clip: &impl Shape,
        filter: Option<Arc<Filter>>,
        backdrop_filter: Option<Arc<Filter>>,
    ) {
        self.scene.push_layer(fill, blend, alpha, transform, clip, filter, backdrop_filter)
    }

    fn push_clip_layer(&mut self, fill: Fill, transform: Affine, clip: &impl Shape) {
        self.scene.push_clip_layer(fill, transform, clip)
    }

    fn push_mask_layer(&mut self, fill: Fill, mode: MaskMode, transform: Affine, clip: &impl Shape) {
        self.scene.push_mask_layer(fill, mode, transform, clip)
    }

    fn pop_layer(&mut self) {
        self.scene.pop_layer()
    }

    fn stroke<'a>(
        &mut self,
        style: &Stroke,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        self.scene.stroke(style, transform, brush, brush_transform, shape, anti_aliasing)
    }

    fn fill<'a>(
        &mut self,
        style: Fill,
        transform: Affine,
        brush: impl Into<PaintRef<'a>>,
        brush_transform: Option<Affine>,
        shape: &impl Shape,
        anti_aliasing: AntiAliasing,
    ) {
        let mut brush = brush.into();
        if let Paint::Solid(c) = &mut brush
            && *c == BLITZ
        {
            let Rgb(r, g, b) = self.selection;
            *c = Color::from_rgb8(r, g, b);
        }
        self.scene.fill(style, transform, brush, brush_transform, shape, anti_aliasing)
    }

    fn draw_glyphs<'a, 's: 'a>(
        &'s mut self,
        font: &'a FontData,
        font_size: f32,
        pixel_snap: GlyphPixelSnap,
        normalized_coords: &'a [NormalizedCoord],
        embolden: Vec2,
        style: impl Into<StyleRef<'a>>,
        brush: impl Into<PaintRef<'a>>,
        brush_alpha: f32,
        transform: Affine,
        glyph_transform: Option<Affine>,
        glyphs: impl Iterator<Item = Glyph> + Clone,
        anti_aliasing: AntiAliasing,
    ) {
        self.scene.draw_glyphs(
            font,
            font_size,
            pixel_snap,
            normalized_coords,
            embolden,
            style,
            brush,
            brush_alpha,
            transform,
            glyph_transform,
            glyphs,
            anti_aliasing,
        )
    }

    fn draw_box_shadow(
        &mut self,
        transform: Affine,
        box_shape: &NonUniformRoundedRect,
        offset: Vec2,
        spread: f64,
        std_dev: f64,
        color: Color,
        kind: BoxShadowKind,
    ) {
        self.scene.draw_box_shadow(transform, box_shape, offset, spread, std_dev, color, kind)
    }
}
