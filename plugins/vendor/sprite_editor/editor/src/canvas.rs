//! The canvas: the sprite, its onion skins, grids, guides and selection,
//! drawn by the editor's own renderer (`crate::gpu`) into a surface. Panning,
//! zooming and painting re-draw only that surface: the sprite's frames are
//! uploaded as textures when they change, and every zoom of them is the
//! shader's nearest sampling, so a pixel is a crisp block at any scale.

use crate::{
    gpu::{surface_element, DrawList, GpuView, MaskPicture, Pictures, Rect},
    panel::SpriteEditor,
    widgets::{color, Cx},
};
use gpui::{prelude::*, Bounds, Hsla, Pixels, Stateful, Window};
use sprite_format::{
    composite::{flatten_with, FlattenOptions},
    document::{Document, Tool},
    model::{SliceKind, Sprite},
    view::{View, ViewOptions},
};
use std::hash::{Hash, Hasher};

/// A hash of what a picture shows, so an unchanged one is not uploaded again.
fn key(parts: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

fn hsla(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    color([r, g, b, 255]).opacity(a)
}

/// The frames shown behind the current one, with the tint of each.
pub fn onion_frames(doc: &Document, opts: &ViewOptions) -> Vec<(usize, [f32; 4])> {
    let mut out = Vec::new();
    if !opts.onion.enabled {
        return out;
    }
    let n = doc.sprite.frames.len();
    let a = opts.onion.opacity;
    for k in 1..=opts.onion.before {
        if doc.frame >= k {
            out.push((doc.frame - k, [1.0, 0.65, 0.65, a]));
        }
    }
    for k in 1..=opts.onion.after {
        if doc.frame + k < n {
            out.push((doc.frame + k, [0.65, 0.75, 1.0, a]));
        }
    }
    out
}

/// Puts the frames the canvas shows into the surface's picture slots: the
/// current frame in slot 0, the onion skins after it.
pub fn upload_pictures(
    pictures: &mut Pictures,
    doc: &Document,
    opts: &ViewOptions,
    onion: &[(usize, [f32; 4])],
) {
    let s = &doc.sprite;
    let flat = FlattenOptions {
        include_hidden: false,
        include_reference: opts.show_reference,
    };
    let (w, h) = (s.width, s.height);
    pictures.set(
        0,
        key((doc.revision(), doc.frame, opts.show_reference)),
        w,
        h,
        || flatten_with(s, doc.frame, flat),
    );
    for (i, (frame, _)) in onion.iter().enumerate() {
        pictures.set(
            1 + i,
            key((doc.revision(), *frame, opts.show_reference, 1u8)),
            w,
            h,
            || flatten_with(s, *frame, flat),
        );
    }
    pictures.truncate(1 + onion.len());
}

/// The selection as the mask picture, or none.
pub fn upload_mask(mask: &mut MaskPicture, doc: &Document) {
    match &doc.selection {
        Some(m) if m.w > 0 && m.h > 0 => {
            mask.set(key(doc.revision()), m.w, m.h, || {
                m.bits.iter().map(|&b| if b { 255 } else { 0 }).collect()
            });
        }
        _ => mask.clear(),
    }
}

/// Everything the canvas draws, in the surface's logical pixels.
pub struct CanvasScene<'a> {
    pub doc: &'a Document,
    pub view: View,
    pub opts: ViewOptions,
    pub hover: Option<(i32, i32)>,
    pub panning: bool,
    pub fg: Hsla,
    pub onion: Vec<(usize, [f32; 4])>,
}

impl CanvasScene<'_> {
    /// Sprite coordinates to the surface's logical pixels.
    fn at(&self, scale: f32, p: [f32; 2]) -> (f32, f32) {
        let v = self.view.to_view(p);
        (v[0] / scale, v[1] / scale)
    }

    pub fn paint(
        &self,
        list: &mut DrawList,
        pictures: &Pictures,
        mask: &MaskPicture,
        size: (f32, f32),
    ) {
        let scale = list.scale();
        let s: &Sprite = &self.doc.sprite;
        let z = self.view.zoom / scale;
        let origin = self.at(scale, [0.0, 0.0]);
        let (sw, sh) = (s.width as f32, s.height as f32);
        let sprite = Rect::new(origin.0, origin.1, sw * z, sh * z);
        let device = 1.0 / scale;
        let bounds = Rect::new(0.0, 0.0, size.0, size.1);

        // Tile preview: the sprite repeated around itself, dimmed.
        let reps: i32 = if self.opts.tile_preview { 1 } else { 0 };
        let whole = Rect::new(
            sprite.x - reps as f32 * sprite.w,
            sprite.y - reps as f32 * sprite.h,
            sprite.w * (2 * reps + 1) as f32,
            sprite.h * (2 * reps + 1) as f32,
        );
        let (a, b) = if self.opts.checker {
            (hsla(204, 204, 204, 1.0), hsla(153, 153, 153, 1.0))
        } else {
            (hsla(40, 40, 46, 1.0), hsla(40, 40, 46, 1.0))
        };
        list.clip(bounds, |list| {
            list.checker(whole, 8.0 / scale, a, b);
            if let Some(bg) = s.background {
                list.fill(whole, color(bg));
            }
            let current = pictures.source(0);
            for dy in -reps..=reps {
                for dx in -reps..=reps {
                    let into = Rect::new(
                        sprite.x + dx as f32 * sprite.w,
                        sprite.y + dy as f32 * sprite.h,
                        sprite.w,
                        sprite.h,
                    );
                    let centre = dx == 0 && dy == 0;
                    for (i, (_, tint)) in self.onion.iter().enumerate() {
                        if centre {
                            if let Some(src) = pictures.source(1 + i) {
                                list.image(src, into, *tint);
                            }
                        }
                    }
                    if let Some(src) = current {
                        list.image(src, into, [1.0, 1.0, 1.0, if centre { 1.0 } else { 0.55 }]);
                    }
                    if !centre {
                        list.fill(into, hsla(0, 0, 0, 0.35));
                    }
                }
            }

            // The canvas border, a device pixel outside the pixels.
            list.outline(
                Rect::new(
                    sprite.x - device,
                    sprite.y - device,
                    sprite.w + 2.0 * device,
                    sprite.h + 2.0 * device,
                ),
                hsla(255, 255, 255, 0.24),
            );

            list.clip(sprite, |list| {
                if self.opts.pixel_grid && self.view.zoom >= 6.0 {
                    list.grid(
                        sprite,
                        (z, z),
                        (sprite.x, sprite.y),
                        device,
                        hsla(255, 255, 255, 0.14),
                    );
                }
                if self.opts.user_grid && self.view.zoom >= 2.0 {
                    let g = s.grid;
                    let cell = (g.w.max(1) as f32 * z, g.h.max(1) as f32 * z);
                    list.grid(
                        sprite,
                        cell,
                        (sprite.x + g.x as f32 * z, sprite.y + g.y as f32 * z),
                        device,
                        hsla(80, 200, 255, 0.43),
                    );
                }
            });

            // Symmetry axes.
            let axis = hsla(255, 80, 200, 0.78);
            if self.doc.settings.mirror_x {
                let x = sprite.x + sprite.w / 2.0;
                list.dashed_line((x, sprite.y), (x, sprite.y + sprite.h), axis);
            }
            if self.doc.settings.mirror_y {
                let y = sprite.y + sprite.h / 2.0;
                list.dashed_line((sprite.x, y), (sprite.x + sprite.w, y), axis);
            }

            if self.opts.show_slices {
                self.slices(list, scale);
            }
            if self.opts.show_pivot {
                let p = self.at(scale, s.pivot);
                let c = hsla(255, 120, 40, 1.0);
                list.segment((p.0 - 6.0, p.1), (p.0 + 6.0, p.1), 1.0, c);
                list.segment((p.0, p.1 - 6.0), (p.0, p.1 + 6.0), 1.0, c);
            }
            if self.opts.show_selection {
                if let Some(src) = mask.source() {
                    list.ants(src, sprite, z, self.opts.ants_phase as f32);
                }
            }
            // The lasso being drawn.
            if self.doc.lasso.len() > 1 {
                let pts: Vec<(f32, f32)> = self
                    .doc
                    .lasso
                    .iter()
                    .map(|p| self.at(scale, [p.0 as f32 + 0.5, p.1 as f32 + 0.5]))
                    .collect();
                for w in pts.windows(2) {
                    list.segment(w[0], w[1], 1.0, hsla(255, 255, 255, 1.0));
                }
            }
            self.cursor(list, scale);
        });
    }

    fn slices(&self, list: &mut DrawList, scale: f32) {
        let s = &self.doc.sprite;
        let rect = |r: [i32; 4]| {
            let a = self.at(scale, [r[0] as f32, r[1] as f32]);
            let b = self.at(scale, [(r[0] + r[2]) as f32, (r[1] + r[3]) as f32]);
            Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1)
        };
        for sl in &s.slices {
            let c = match sl.kind {
                SliceKind::Region => hsla(80, 220, 255, 1.0),
                SliceKind::Hitbox => hsla(255, 80, 80, 1.0),
                SliceKind::Hurtbox => hsla(90, 230, 120, 1.0),
                SliceKind::Socket => hsla(255, 220, 60, 1.0),
            };
            let r = rect(sl.rect);
            if sl.kind == SliceKind::Socket {
                let (cx, cy) = (r.x + r.w / 2.0, r.y + r.h / 2.0);
                list.segment((cx - 5.0, cy), (cx + 5.0, cy), 1.0, c);
                list.segment((cx, cy - 5.0), (cx, cy + 5.0), 1.0, c);
            } else {
                list.outline(r, c);
            }
            if let Some(n) = sl.nine {
                let x0 = rect([sl.rect[0] + n[0], sl.rect[1], 0, sl.rect[3]]).x;
                let x1 = rect([sl.rect[0] + sl.rect[2] - n[2], sl.rect[1], 0, sl.rect[3]]).x;
                let y0 = rect([sl.rect[0], sl.rect[1] + n[1], sl.rect[2], 0]).y;
                let y1 = rect([sl.rect[0], sl.rect[1] + sl.rect[3] - n[3], sl.rect[2], 0]).y;
                list.dashed_line((x0, r.y), (x0, r.y + r.h), c);
                list.dashed_line((x1, r.y), (x1, r.y + r.h), c);
                list.dashed_line((r.x, y0), (r.x + r.w, y0), c);
                list.dashed_line((r.x, y1), (r.x + r.w, y1), c);
            }
        }
        if let Some(r) = self.doc.preview_slice {
            list.outline(rect(r), hsla(80, 220, 255, 1.0));
        }
    }

    /// The brush's footprint under the pointer.
    fn cursor(&self, list: &mut DrawList, scale: f32) {
        let ghost = matches!(
            self.doc.tool,
            Tool::Pencil
                | Tool::Eraser
                | Tool::Line
                | Tool::Rect
                | Tool::Ellipse
                | Tool::Fill
                | Tool::Eyedropper
        );
        let (Some(p), true, false) = (self.hover, ghost, self.panning) else {
            return;
        };
        let brush = self.doc.settings.brush_size.max(1) as i32;
        let lo = -((brush - 1) / 2);
        let a = self.at(scale, [(p.0 + lo) as f32, (p.1 + lo) as f32]);
        let b = self.at(
            scale,
            [(p.0 + lo + brush) as f32, (p.1 + lo + brush) as f32],
        );
        let r = Rect::new(a.0, a.1, b.0 - a.0, b.1 - a.1);
        let d = 1.0 / scale;
        list.outline(
            Rect::new(r.x - d, r.y - d, r.w + 2.0 * d, r.h + 2.0 * d),
            self.fg.opacity(0.9),
        );
        list.outline(r, hsla(255, 255, 255, 0.9));
    }
}

impl SpriteEditor {
    /// The canvas element: a surface the editor's renderer draws the sprite
    /// into, and the pointer handlers' place.
    pub(crate) fn canvas_element(
        &mut self,
        window: &mut Window,
        cx: &mut Cx,
    ) -> Stateful<gpui::Div> {
        let scale = Self::device_scale(window);
        let size = self.canvas_size.get();
        if !self.fitted && size[0] > 0.0 && size[1] > 0.0 {
            self.fit(window);
        }
        let origin = self.canvas_origin.clone();
        let size_cell = self.canvas_size.clone();
        let entity = cx.entity();
        let id = cx.entity_id();
        let _ = scale;
        surface_element(
            "sprite-canvas",
            &self.gpu.canvas.clone(),
            window,
            move |g: &mut GpuView, bounds: Bounds<Pixels>, window, cx| {
                let o = [f32::from(bounds.origin.x), f32::from(bounds.origin.y)];
                let s = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
                origin.set(o);
                if size_cell.get() != s {
                    size_cell.set(s);
                    cx.notify(id);
                }
                let ed = entity.read(cx);
                let theme = ui::ActiveTheme::theme(cx);
                let background = theme.background;
                let scene = CanvasScene {
                    doc: &ed.doc,
                    view: ed.view,
                    opts: ed.opts,
                    hover: ed.hover,
                    panning: ed.pan_from.is_some(),
                    fg: color(ed.doc.fg),
                    onion: onion_frames(&ed.doc, &ed.opts),
                };
                upload_pictures(&mut g.pictures, &scene.doc, &scene.opts, &scene.onion);
                upload_mask(&mut g.mask, scene.doc);
                g.draw(window, background, |list, pictures, mask| {
                    scene.paint(list, pictures, mask, (s[0], s[1]));
                })
            },
        )
        .size_full()
        .absolute()
        .inset_0()
    }
}
