//! The palette: every swatch drawn by the editor's own renderer into one
//! surface (a 256-colour palette is one draw, not 256 elements). The grid's
//! geometry and hit test are `sprite_format::swatches`.

use crate::{
    gpu::{surface_element, DrawList, GpuView, Rect},
    panel::SpriteEditor,
    widgets::color,
};
use gpui::{prelude::*, *};
use sprite_format::swatches::{Grid, CELL};
use std::cell::Cell;
use std::rc::Rc;

/// Where the palette surface is, how wide, and what the pointer is over.
pub struct PaletteUi {
    pub origin: Rc<Cell<[f32; 2]>>,
    pub width: Rc<Cell<f32>>,
    pub hover: Option<usize>,
}

impl Default for PaletteUi {
    fn default() -> Self {
        Self {
            origin: Rc::new(Cell::new([0.0, 0.0])),
            // Until it has painted: the side column's content width.
            width: Rc::new(Cell::new(272.0)),
            hover: None,
        }
    }
}

fn paint(
    list: &mut DrawList,
    grid: Grid,
    colors: &[[u8; 4]],
    fg: [u8; 4],
    bg: [u8; 4],
    hover: Option<usize>,
    ink: Hsla,
    accent: Hsla,
) {
    let px = 1.0 / list.scale();
    for (i, c) in colors.iter().enumerate() {
        let [x, y, s] = grid.rect(i);
        let r = Rect::new(x, y, s, s);
        // A translucent colour shows over a small checker.
        if c[3] < 255 {
            list.checker(
                r,
                4.0,
                color([204, 204, 204, 255]),
                color([153, 153, 153, 255]),
            );
        }
        let (is_fg, is_bg) = (*c == fg, *c == bg);
        let border = if is_fg {
            accent
        } else if is_bg {
            ink.opacity(0.7)
        } else {
            ink.opacity(0.18)
        };
        let width = if is_fg { 2.0 } else { px };
        list.quad(r, 2.0, color(*c), width, border, false);
        if hover == Some(i) && !is_fg {
            list.outline(r, ink.opacity(0.9));
        }
    }
    let _ = CELL;
}

impl SpriteEditor {
    /// The swatch under a window position.
    fn swatch_at(&self, p: Point<Pixels>) -> Option<usize> {
        let o = self.pal.origin.get();
        let grid = Grid::new(self.pal.width.get());
        grid.hit(
            f32::from(p.x) - o[0],
            f32::from(p.y) - o[1],
            self.doc.sprite.palette.colors.len(),
        )
    }

    pub(crate) fn palette_element(
        &mut self,
        window: &mut Window,
        cx: &mut crate::widgets::Cx,
    ) -> impl IntoElement {
        let count = self.doc.sprite.palette.colors.len();
        let grid = Grid::new(self.pal.width.get());
        let entity = cx.entity();
        let (origin, width) = (self.pal.origin.clone(), self.pal.width.clone());
        let id = cx.entity_id();
        surface_element(
            "sprite-palette",
            &self.gpu.palette.clone(),
            window,
            move |g: &mut GpuView, bounds: Bounds<Pixels>, window, cx| {
                origin.set([f32::from(bounds.origin.x), f32::from(bounds.origin.y)]);
                let w = f32::from(bounds.size.width);
                if (width.get() - w).abs() > 0.5 {
                    width.set(w);
                    cx.notify(id);
                }
                let ed = entity.read(cx);
                let theme = ui::ActiveTheme::theme(cx);
                let (ink, accent, bg) = (theme.foreground, theme.accent, theme.sidebar);
                let grid = Grid::new(w);
                let colors = ed.doc.sprite.palette.colors.clone();
                let (fg, back) = (ed.doc.fg, ed.doc.bg);
                let hover = ed.pal.hover;
                g.draw(window, bg, |list, _, _| {
                    paint(list, grid, &colors, fg, back, hover, ink, accent)
                })
            },
        )
        .w_full()
        .h(px(grid.height(count)))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, ev: &MouseDownEvent, w, cx| {
                let Some(i) = this.swatch_at(ev.position) else {
                    return;
                };
                let c = this.doc.sprite.palette.colors[i];
                if ev.modifiers.alt {
                    this.act(cx, |d| {
                        d.structural("Remove color", |s| {
                            if i < s.palette.colors.len() {
                                s.palette.colors.remove(i);
                            }
                            Ok(())
                        });
                    });
                } else {
                    this.act_w(w, cx, |d| d.fg = c);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Right,
            cx.listener(|this, ev: &MouseDownEvent, w, cx| {
                if let Some(i) = this.swatch_at(ev.position) {
                    let c = this.doc.sprite.palette.colors[i];
                    this.act_w(w, cx, |d| d.bg = c);
                }
            }),
        )
        .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
            let hover = this.swatch_at(ev.position);
            if hover != this.pal.hover {
                this.pal.hover = hover;
                cx.notify();
            }
        }))
        .on_hover(cx.listener(|this, over: &bool, _, cx| {
            if !over && this.pal.hover.is_some() {
                this.pal.hover = None;
                cx.notify();
            }
        }))
    }
}
