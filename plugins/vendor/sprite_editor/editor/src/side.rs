//! The content of the editor's side panels: tool options, color, layers, animation tags,
//! slices and whole-sprite operations. The dock (`dock.rs`) puts each in a panel.

use crate::{
    panel::SpriteEditor,
    widgets::{bytes, chip, color, column, heading, icon_button, stepper, toggle, Cx},
};
use gpui::{prelude::FluentBuilder as _, *};
use sprite_format::{
    document::InkKind,
    edit::{Adjust, Anchor},
    raster::BrushShape,
    selection::Combine,
    BlendMode, Direction, Palette, SliceKind,
};
use ui::{color_picker::ColorPicker, IconName};
use ui::{h_flex, input::TextInput, v_flex, ActiveTheme as _};

fn cycle<T: std::marker::Copy + PartialEq>(all: &[T], cur: T, delta: isize) -> T {
    let i = all.iter().position(|x| *x == cur).unwrap_or(0) as isize;
    all[(i + delta).rem_euclid(all.len() as isize) as usize]
}

impl SpriteEditor {
    // ── tool options ────────────────────────────────────────────────────────

    pub(crate) fn tab_tool(&mut self, cx: &mut Cx) -> impl IntoElement {
        use sprite_format::document::Tool;
        let s = self.doc.settings.clone();
        let tool = self.doc.tool;
        // Only the options the active tool reads are shown.
        let draws = matches!(
            tool,
            Tool::Pencil | Tool::Eraser | Tool::Line | Tool::Rect | Tool::Ellipse
        );
        let shapes = matches!(tool, Tool::Rect | Tool::Ellipse);
        let fills = matches!(tool, Tool::Fill | Tool::Wand);
        let selects = matches!(
            tool,
            Tool::SelectRect | Tool::SelectEllipse | Tool::Lasso | Tool::Wand | Tool::Move
        );
        let mut c = column().child(heading(tool.label(), cx));
        if draws {
            c = c
                .child(stepper(
                    "brush",
                    "Size",
                    s.brush_size.to_string(),
                    cx,
                    |this, _, cx| {
                        this.act(cx, |d| {
                            d.settings.brush_size = d.settings.brush_size.saturating_sub(1).max(1)
                        })
                    },
                    |this, _, cx| {
                        this.act(cx, |d| {
                            d.settings.brush_size = (d.settings.brush_size + 1).min(64)
                        })
                    },
                ))
                .child(
                    h_flex()
                        .gap_1()
                        .child(chip(
                            "shape-round",
                            "Round",
                            s.shape == BrushShape::Round,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.settings.shape = BrushShape::Round),
                        ))
                        .child(chip(
                            "shape-square",
                            "Square",
                            s.shape == BrushShape::Square,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.settings.shape = BrushShape::Square),
                        )),
                )
                .child(heading("Ink", cx))
                .child(h_flex().gap_1().flex_wrap().children(InkKind::ALL.map(|k| {
                    chip(
                        format!("ink-{k:?}"),
                        k.label(),
                        s.ink == k,
                        cx,
                        move |this, _, cx| this.act(cx, |d| d.settings.ink = k),
                    )
                })))
                .when(
                    matches!(s.ink, InkKind::Lighten | InkKind::Darken | InkKind::Dither),
                    |c| {
                        c.child(stepper(
                            "amount",
                            "Amount",
                            format!("{:.0}%", s.amount * 100.0),
                            cx,
                            |this, _, cx| {
                                this.act(cx, |d| {
                                    d.settings.amount = (d.settings.amount - 0.1).max(0.1)
                                })
                            },
                            |this, _, cx| {
                                this.act(cx, |d| {
                                    d.settings.amount = (d.settings.amount + 0.1).min(1.0)
                                })
                            },
                        ))
                    },
                )
                .child(heading("Drawing", cx))
                .child(toggle(
                    "pp",
                    "Pixel perfect",
                    s.pixel_perfect,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.pixel_perfect = v),
                ))
                .child(toggle(
                    "mx",
                    "Mirror horizontally",
                    s.mirror_x,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.mirror_x = v),
                ))
                .child(toggle(
                    "my",
                    "Mirror vertically",
                    s.mirror_y,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.mirror_y = v),
                ))
                .child(toggle(
                    "tiled",
                    "Draw tiled (wrap edges)",
                    s.tiled,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.tiled = v),
                ));
        }
        if shapes {
            c = c.child(toggle(
                "filled",
                "Filled shapes",
                s.shape_filled,
                cx,
                |this, v, _, cx| this.act(cx, |d| d.settings.shape_filled = v),
            ));
        }
        if fills {
            c = c
                .child(heading("Fill and wand", cx))
                .child(stepper(
                    "tol",
                    "Tolerance",
                    s.tolerance.to_string(),
                    cx,
                    |this, _, cx| {
                        this.act(cx, |d| {
                            d.settings.tolerance = d.settings.tolerance.saturating_sub(8)
                        })
                    },
                    |this, _, cx| {
                        this.act(cx, |d| {
                            d.settings.tolerance = d.settings.tolerance.saturating_add(8)
                        })
                    },
                ))
                .child(toggle(
                    "contig",
                    "Contiguous",
                    s.contiguous,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.contiguous = v),
                ))
                .child(toggle(
                    "allsample",
                    "Sample all layers",
                    s.sample_all_layers,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.sample_all_layers = v),
                ));
        }
        if tool == Tool::Eyedropper {
            c = c.child(toggle(
                "allsample",
                "Sample all layers",
                s.sample_all_layers,
                cx,
                |this, v, _, cx| this.act(cx, |d| d.settings.sample_all_layers = v),
            ));
        }
        if selects {
            c = c
                .child(heading("Selection", cx))
                .child(
                    h_flex().gap_1().flex_wrap().children(
                        [
                            ("Replace", Combine::Replace),
                            ("Add", Combine::Add),
                            ("Subtract", Combine::Subtract),
                            ("Intersect", Combine::Intersect),
                        ]
                        .map(|(l, m)| {
                            chip(
                                format!("sel-{l}"),
                                l,
                                s.select_mode == m,
                                cx,
                                move |this, _, cx| this.act(cx, |d| d.settings.select_mode = m),
                            )
                        }),
                    ),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .flex_wrap()
                        .child(chip("sel-all", "All", false, cx, |this, _, cx| {
                            this.act(cx, |d| d.select_all())
                        }))
                        .child(chip("sel-none", "None", false, cx, |this, _, cx| {
                            this.act(cx, |d| d.deselect())
                        }))
                        .child(chip("sel-inv", "Invert", false, cx, |this, _, cx| {
                            this.act(cx, |d| d.invert_selection())
                        }))
                        .child(chip("sel-grow", "Grow", false, cx, |this, _, cx| {
                            this.act(cx, |d| d.grow_selection(1))
                        }))
                        .child(chip("sel-shrink", "Shrink", false, cx, |this, _, cx| {
                            this.act(cx, |d| d.grow_selection(-1))
                        }))
                        .child(chip("sel-fill", "Fill", false, cx, |this, _, cx| {
                            this.act(cx, |d| d.fill_selection())
                        })),
                );
        }
        if !(draws || fills || selects || tool == Tool::Eyedropper) {
            c = c.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground.opacity(0.55))
                    .child("This tool has no options. The wheel zooms at the pointer; space or the middle button pans."),
            );
        }
        c
    }

    // ── colors and palette ──────────────────────────────────────────────────

    pub(crate) fn tab_color(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let grid = self.palette_element(window, cx);
        column()
            .child(heading("Foreground and background", cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(ColorPicker::new(&self.fg_picker))
                    .child(chip("pal-swap-top", "Swap", false, cx, |this, w, cx| {
                        this.act_w(w, cx, |d| std::mem::swap(&mut d.fg, &mut d.bg))
                    }))
                    .child(ColorPicker::new(&self.bg_picker)),
            )
            .child(heading("Palette", cx))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground.opacity(0.55))
                    .child("Click: foreground. Right-click: background. Alt-click: remove."),
            )
            .child(grid)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "pal-add",
                        "Add foreground",
                        false,
                        cx,
                        |this, _, cx| {
                            let c = this.doc.fg;
                            this.act(cx, |d| {
                                d.structural("Add color", |s| {
                                    s.palette.add(c);
                                    Ok(())
                                });
                            });
                        },
                    ))
                    .child(chip(
                        "pal-extract",
                        "From sprite",
                        false,
                        cx,
                        |this, _, cx| {
                            this.act(cx, |d| {
                                let px = sprite_format::flatten(&d.sprite, d.frame);
                                let p = Palette::extract(&px, 64);
                                d.structural("Palette from sprite", |s| {
                                    s.palette = p;
                                    Ok(())
                                });
                            });
                        },
                    ))
                    .child(chip(
                        "pal-ramp",
                        "Ramp fg to bg",
                        false,
                        cx,
                        |this, _, cx| {
                            let (a, b) = (this.doc.fg, this.doc.bg);
                            this.act(cx, |d| {
                                d.structural("Color ramp", |s| {
                                    for c in Palette::ramp(
                                        a,
                                        if b[3] == 0 { [255, 255, 255, 255] } else { b },
                                        8,
                                    ) {
                                        s.palette.add(c);
                                    }
                                    Ok(())
                                });
                            });
                        },
                    ))
                    .child(chip("pal-swap", "Swap", false, cx, |this, w, cx| {
                        this.act_w(w, cx, |d| std::mem::swap(&mut d.fg, &mut d.bg))
                    })),
            )
            .child(heading("Presets", cx))
            .child(
                h_flex().gap_1().flex_wrap().children(
                    Palette::presets()
                        .into_iter()
                        .enumerate()
                        .map(|(i, (name, pal))| {
                            chip(
                                format!("preset-{i}"),
                                name,
                                false,
                                cx,
                                move |this, _, cx| {
                                    let pal = pal.clone();
                                    this.act(cx, |d| {
                                        d.structural("Load palette", |s| {
                                            s.palette = pal;
                                            Ok(())
                                        });
                                    });
                                },
                            )
                        }),
                ),
            )
            .child(heading("Replace color", cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(18.0)).bg(color(self.doc.fg)).border_1())
                    .child(div().text_xs().child("to"))
                    .child(div().size(px(18.0)).bg(color(self.doc.bg)).border_1())
                    .child(chip(
                        "replace",
                        "Replace in layer",
                        false,
                        cx,
                        |this, _, cx| {
                            let (a, b) = (this.doc.fg, this.doc.bg);
                            this.act(cx, |d| d.replace_color(a, b));
                        },
                    )),
            )
            .child(heading("Adjust layer colors", cx))
            .child(
                h_flex().gap_1().flex_wrap().children(
                    [
                        ("Invert", Adjust::Invert),
                        ("Grayscale", Adjust::Grayscale),
                        ("Hue +30", Adjust::Hue(30.0)),
                        ("Hue -30", Adjust::Hue(-30.0)),
                        ("Saturate", Adjust::Saturation(1.25)),
                        ("Desaturate", Adjust::Saturation(0.8)),
                        ("Brighter", Adjust::Brightness(0.08)),
                        ("Darker", Adjust::Brightness(-0.08)),
                        ("Contrast +", Adjust::Contrast(1.2)),
                        ("Contrast -", Adjust::Contrast(0.85)),
                        ("Posterize 4", Adjust::Posterize(4)),
                        ("Hard alpha", Adjust::AlphaThreshold(128)),
                    ]
                    .map(|(l, a)| {
                        chip(format!("adj-{l}"), l, false, cx, move |this, _, cx| {
                            this.act(cx, |d| d.adjust_cel(a))
                        })
                    }),
                ),
            )
            .child(chip(
                "outline",
                "Outline with foreground",
                false,
                cx,
                |this, _, cx| this.act(cx, |d| d.outline_cel()),
            ))
    }

    // ── layers ──────────────────────────────────────────────────────────────

    pub(crate) fn tab_layers(&mut self, cx: &mut Cx) -> impl IntoElement {
        let theme = cx.theme().clone();
        let n = self.doc.sprite.layers.len();
        let cur = self.doc.layer;
        let l = self.doc.sprite.layers[cur].clone();
        let mut list = v_flex().w_full();
        for i in (0..n).rev() {
            let layer = &self.doc.sprite.layers[i];
            list = list.child(
                h_flex()
                    .id(("layer-row", i))
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .cursor_pointer()
                    .when(i == cur, |d| d.bg(theme.accent.opacity(0.18)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.act_w(w, cx, |d| {
                            d.layer = i;
                            d.touch();
                        });
                    }))
                    .items_center()
                    .child(icon_button(
                        ("layer-eye", i),
                        if layer.visible {
                            IconName::Eye
                        } else {
                            IconName::EyeOff
                        },
                        "Show / hide",
                        false,
                        cx,
                        move |this, w, cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Layer visibility", |s| {
                                    s.layers[i].visible = !s.layers[i].visible;
                                    Ok(())
                                });
                            })
                        },
                    ))
                    .child(icon_button(
                        ("layer-lock", i),
                        IconName::Lock,
                        "Lock / unlock",
                        layer.locked,
                        cx,
                        move |this, w, cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Layer lock", |s| {
                                    s.layers[i].locked = !s.layers[i].locked;
                                    Ok(())
                                });
                            })
                        },
                    ))
                    .child(div().flex_1().text_sm().child(layer.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground.opacity(0.5))
                            .child(format!("{}%", (layer.opacity * 100.0).round())),
                    ),
            );
        }
        column()
            .child(heading("Layers", cx))
            .child(list)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("l-new", "New", false, cx, |this, w, cx| {
                        this.new_layer(w, cx)
                    }))
                    .child(chip("l-dup", "Duplicate", false, cx, |this, w, cx| {
                        this.duplicate_layer(w, cx)
                    }))
                    .child(chip("l-del", "Delete", false, cx, |this, w, cx| {
                        this.delete_layer(w, cx)
                    }))
                    .child(chip("l-merge", "Merge down", false, cx, |this, w, cx| {
                        this.merge_down(w, cx)
                    }))
                    .child(chip("l-up", "Raise", false, cx, |this, w, cx| {
                        let at = this.doc.layer;
                        this.act_w(w, cx, |d| {
                            if at + 1 < d.sprite.layers.len() {
                                d.structural("Move layer", |s| {
                                    s.move_layer(at, 1);
                                    Ok(())
                                });
                                d.layer = at + 1;
                            }
                        });
                    }))
                    .child(chip("l-dn", "Lower", false, cx, |this, w, cx| {
                        let at = this.doc.layer;
                        this.act_w(w, cx, |d| {
                            if at > 0 {
                                d.structural("Move layer", |s| {
                                    s.move_layer(at, -1);
                                    Ok(())
                                });
                                d.layer = at - 1;
                            }
                        });
                    })),
            )
            .child(heading("Selected layer", cx))
            .child(TextInput::new(&self.inputs.layer_name).w_full())
            .child(stepper(
                "opacity",
                "Opacity",
                format!("{}%", (l.opacity * 100.0).round()),
                cx,
                move |this, w, cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Layer opacity", |s| {
                            s.layers[cur].opacity = (s.layers[cur].opacity - 0.1).max(0.0);
                            Ok(())
                        });
                    })
                },
                move |this, w, cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Layer opacity", |s| {
                            s.layers[cur].opacity = (s.layers[cur].opacity + 0.1).min(1.0);
                            Ok(())
                        });
                    })
                },
            ))
            .child(stepper(
                "blend",
                "Blend",
                l.blend.label(),
                cx,
                move |this, w, cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Blend mode", |s| {
                            s.layers[cur].blend = cycle(&BlendMode::ALL, s.layers[cur].blend, -1);
                            Ok(())
                        });
                    })
                },
                move |this, w, cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Blend mode", |s| {
                            s.layers[cur].blend = cycle(&BlendMode::ALL, s.layers[cur].blend, 1);
                            Ok(())
                        });
                    })
                },
            ))
            .child(toggle(
                "reference",
                "Reference layer (not exported)",
                l.reference,
                cx,
                move |this, v, w, cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Reference layer", |s| {
                            s.layers[cur].reference = v;
                            Ok(())
                        });
                    })
                },
            ))
    }

    // ── tags ────────────────────────────────────────────────────────────────

    pub(crate) fn tab_tags(&mut self, cx: &mut Cx) -> impl IntoElement {
        let theme = cx.theme().clone();
        let tags = self.doc.sprite.tags.clone();
        let last = self.doc.sprite.frames.len().saturating_sub(1);
        let sel = self.sel_tag.filter(|i| *i < tags.len());
        let mut list = v_flex().w_full();
        for (i, t) in tags.iter().enumerate() {
            list = list.child(
                h_flex()
                    .id(("tag-row", i))
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .cursor_pointer()
                    .when(sel == Some(i), |d| d.bg(theme.accent.opacity(0.18)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.sel_tag = if this.sel_tag == Some(i) {
                            None
                        } else {
                            Some(i)
                        };
                        this.sync_inputs(w, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size(px(10.0))
                            .bg(color([t.color[0], t.color[1], t.color[2], 255])),
                    )
                    .child(div().flex_1().text_sm().child(t.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground.opacity(0.6))
                            .child(format!(
                                "{}-{}  {}",
                                t.from + 1,
                                t.to + 1,
                                t.direction.label()
                            )),
                    ),
            );
        }
        let mut c = column()
            .child(heading("Animation tags", cx))
            .child(div().text_xs().text_color(theme.foreground.opacity(0.55)).child(
                "A tag is a named animation: a frame range and how it plays. Select one to preview it and export it as a GIF.",
            ))
            .child(list)
            .child(
                h_flex()
                    .gap_1()
                    .child(chip("tag-add", "Add tag at this frame", false, cx, |this, w, cx| {
                        let f = this.doc.frame;
                        this.act_w(w, cx, |d| {
                            d.structural("Add tag", |s| {
                                s.add_tag(f, f);
                                Ok(())
                            });
                        });
                        this.sel_tag = Some(this.doc.sprite.tags.len() - 1);
                        this.sync_inputs(w, cx);
                    }))
                    .child(chip("tag-del", "Delete", false, cx, move |this, w, cx| {
                        if let Some(i) = sel {
                            this.act_w(w, cx, |d| {
                                d.structural("Delete tag", |s| {
                                    s.tags.remove(i);
                                    Ok(())
                                });
                            });
                            this.sel_tag = None;
                            this.sync_inputs(w, cx);
                        }
                    })),
            );
        if let Some(i) = sel {
            let t = tags[i].clone();
            let edit = |f: fn(&mut sprite_format::Tag, usize)| {
                move |this: &mut SpriteEditor, w: &mut Window, cx: &mut Cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Edit tag", |s| {
                            if let Some(t) = s.tags.get_mut(i) {
                                f(t, last);
                            }
                            Ok(())
                        });
                    })
                }
            };
            c = c
                .child(heading("Selected tag", cx))
                .child(TextInput::new(&self.inputs.tag_name).w_full())
                .child(stepper(
                    "tag-from",
                    "From frame",
                    (t.from + 1).to_string(),
                    cx,
                    edit(|t, _| t.from = t.from.saturating_sub(1)),
                    edit(|t, last| t.from = (t.from + 1).min(t.to).min(last)),
                ))
                .child(stepper(
                    "tag-to",
                    "To frame",
                    (t.to + 1).to_string(),
                    cx,
                    edit(|t, _| t.to = t.to.saturating_sub(1).max(t.from)),
                    edit(|t, last| t.to = (t.to + 1).min(last)),
                ))
                .child(stepper(
                    "tag-dir",
                    "Direction",
                    t.direction.label(),
                    cx,
                    edit(|t, _| t.direction = cycle(&Direction::ALL, t.direction, -1)),
                    edit(|t, _| t.direction = cycle(&Direction::ALL, t.direction, 1)),
                ))
                .child(stepper(
                    "tag-rep",
                    "Repeat",
                    if t.repeat == 0 {
                        "forever".to_owned()
                    } else {
                        t.repeat.to_string()
                    },
                    cx,
                    edit(|t, _| t.repeat = t.repeat.saturating_sub(1)),
                    edit(|t, _| t.repeat = (t.repeat + 1).min(99)),
                ));
        }
        c.child(heading("Frame timing", cx)).child(chip(
            "dur-all",
            "Set every frame to this frame's duration",
            false,
            cx,
            |this, w, cx| {
                let ms = this.doc.sprite.frames[this.doc.frame].duration_ms;
                this.act_w(w, cx, |d| {
                    d.structural("Frame durations", |s| {
                        for f in &mut s.frames {
                            f.duration_ms = ms;
                        }
                        Ok(())
                    });
                });
            },
        ))
    }

    // ── slices ──────────────────────────────────────────────────────────────

    pub(crate) fn tab_slices(&mut self, cx: &mut Cx) -> impl IntoElement {
        let theme = cx.theme().clone();
        let slices = self.doc.sprite.slices.clone();
        let sel = self.sel_slice.filter(|i| *i < slices.len());
        let mut list = v_flex().w_full();
        for (i, sl) in slices.iter().enumerate() {
            list = list.child(
                h_flex()
                    .id(("slice-row", i))
                    .w_full()
                    .px_2()
                    .py_1()
                    .gap_2()
                    .cursor_pointer()
                    .when(sel == Some(i), |d| d.bg(theme.accent.opacity(0.18)))
                    .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                        this.sel_slice = Some(i);
                        this.sync_inputs(w, cx);
                        cx.notify();
                    }))
                    .child(div().flex_1().text_sm().child(sl.name.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground.opacity(0.6))
                            .child(format!(
                                "{}  {}x{}",
                                sl.kind.label(),
                                sl.rect[2],
                                sl.rect[3]
                            )),
                    ),
            );
        }
        let mut c = column()
            .child(heading("Slices", cx))
            .child(div().text_xs().text_color(theme.foreground.opacity(0.55)).child(
                "Regions, hit boxes, hurt boxes and sockets, drawn with the Slice tool (S). Games read them from the sprite.",
            ))
            .child(list)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("sl-sel", "From selection", false, cx, |this, w, cx| {
                        if let Some(b) = this.doc.selection.as_ref().and_then(|m| m.bounds()) {
                            this.act_w(w, cx, |d| {
                                d.structural("Add slice", |s| {
                                    s.add_slice(SliceKind::Region, b);
                                    Ok(())
                                });
                            });
                            this.sel_slice = Some(this.doc.sprite.slices.len() - 1);
                            this.sync_inputs(w, cx);
                        }
                    }))
                    .child(chip("sl-del", "Delete", false, cx, move |this, w, cx| {
                        if let Some(i) = sel {
                            this.act_w(w, cx, |d| {
                                d.structural("Delete slice", |s| {
                                    s.slices.remove(i);
                                    Ok(())
                                });
                            });
                            this.sel_slice = None;
                            this.sync_inputs(w, cx);
                        }
                    })),
            );
        if let Some(i) = sel {
            let sl = slices[i].clone();
            let edit = |f: fn(&mut sprite_format::Slice)| {
                move |this: &mut SpriteEditor, w: &mut Window, cx: &mut Cx| {
                    this.act_w(w, cx, |d| {
                        d.structural("Edit slice", |s| {
                            if let Some(sl) = s.slices.get_mut(i) {
                                f(sl);
                            }
                            Ok(())
                        });
                    })
                }
            };
            c = c
                .child(heading("Selected slice", cx))
                .child(TextInput::new(&self.inputs.slice_name).w_full())
                .child(stepper(
                    "sl-kind",
                    "Kind",
                    sl.kind.label(),
                    cx,
                    edit(|s| s.kind = cycle(&SliceKind::ALL, s.kind, -1)),
                    edit(|s| s.kind = cycle(&SliceKind::ALL, s.kind, 1)),
                ))
                .child(stepper(
                    "sl-x",
                    "X",
                    sl.rect[0].to_string(),
                    cx,
                    edit(|s| s.rect[0] -= 1),
                    edit(|s| s.rect[0] += 1),
                ))
                .child(stepper(
                    "sl-y",
                    "Y",
                    sl.rect[1].to_string(),
                    cx,
                    edit(|s| s.rect[1] -= 1),
                    edit(|s| s.rect[1] += 1),
                ))
                .child(stepper(
                    "sl-w",
                    "Width",
                    sl.rect[2].to_string(),
                    cx,
                    edit(|s| s.rect[2] = (s.rect[2] - 1).max(1)),
                    edit(|s| s.rect[2] += 1),
                ))
                .child(stepper(
                    "sl-h",
                    "Height",
                    sl.rect[3].to_string(),
                    cx,
                    edit(|s| s.rect[3] = (s.rect[3] - 1).max(1)),
                    edit(|s| s.rect[3] += 1),
                ))
                .child(toggle(
                    "sl-nine",
                    "Nine-slice borders",
                    sl.nine.is_some(),
                    cx,
                    move |this, v, w, cx| {
                        this.act_w(w, cx, |d| {
                            d.structural("Nine-slice", |s| {
                                if let Some(sl) = s.slices.get_mut(i) {
                                    sl.nine = v.then_some([1, 1, 1, 1]);
                                }
                                Ok(())
                            });
                        })
                    },
                ));
            if let Some(n) = sl.nine {
                for (k, name) in ["Left", "Top", "Right", "Bottom"].into_iter().enumerate() {
                    let step = move |delta: i32| {
                        move |this: &mut SpriteEditor, w: &mut Window, cx: &mut Cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Nine-slice border", |s| {
                                    if let Some(Some(nine)) =
                                        s.slices.get_mut(i).map(|sl| sl.nine.as_mut())
                                    {
                                        nine[k] = (nine[k] + delta).max(0);
                                    }
                                    Ok(())
                                });
                            })
                        }
                    };
                    c = c.child(stepper(
                        &format!("nine-{k}"),
                        name,
                        n[k].to_string(),
                        cx,
                        step(-1),
                        step(1),
                    ));
                }
            }
        }
        c
    }

    // ── whole-sprite operations ─────────────────────────────────────────────

    pub(crate) fn tab_sprite(&mut self, cx: &mut Cx) -> impl IntoElement {
        let s = &self.doc.sprite;
        let (ppu, bg, anchor) = (s.pixels_per_unit, s.background, self.anchor);
        let anchors = [
            Anchor::TopLeft,
            Anchor::Top,
            Anchor::TopRight,
            Anchor::Left,
            Anchor::Centre,
            Anchor::Right,
            Anchor::BottomLeft,
            Anchor::Bottom,
            Anchor::BottomRight,
        ];
        let mut anchor_grid = v_flex().gap(px(2.0));
        for row in anchors.chunks(3) {
            anchor_grid =
                anchor_grid.child(h_flex().gap(px(2.0)).children(row.iter().copied().map(|a| {
                    chip(
                        format!("anchor-{a:?}"),
                        if a == anchor { "o" } else { "." },
                        a == anchor,
                        cx,
                        move |this, _, cx| {
                            this.anchor = a;
                            cx.notify();
                        },
                    )
                })));
        }
        column()
            .child(heading("Canvas size", cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.canvas_w)))
                    .child(div().text_xs().child("x"))
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.canvas_h))),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(anchor_grid)
                    .child(chip("canvas-apply", "Resize canvas", false, cx, |this, w, cx| {
                        if let Some((nw, nh)) = this.size_fields(&this.inputs.canvas_w, &this.inputs.canvas_h, cx) {
                            let a = this.anchor;
                            this.act_w(w, cx, |d| {
                                d.structural("Resize canvas", |s| sprite_format::edit::resize_canvas(s, nw, nh, a));
                            });
                            this.refit();
                        }
                    })),
            )
            .child(heading("Scale", cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.scale_w)))
                    .child(div().text_xs().child("x"))
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.scale_h)))
                    .child(chip("scale-apply", "Scale", false, cx, |this, w, cx| {
                        if let Some((nw, nh)) = this.size_fields(&this.inputs.scale_w, &this.inputs.scale_h, cx) {
                            this.act_w(w, cx, |d| {
                                d.structural("Scale sprite", |s| sprite_format::edit::scale_sprite(s, nw, nh));
                            });
                            this.refit();
                        }
                    })),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("x2", "x2", false, cx, |this, w, cx| this.scale_by(2, 1, w, cx)))
                    .child(chip("x3", "x3", false, cx, |this, w, cx| this.scale_by(3, 1, w, cx)))
                    .child(chip("x4", "x4", false, cx, |this, w, cx| this.scale_by(4, 1, w, cx)))
                    .child(chip("d2", "/2", false, cx, |this, w, cx| this.scale_by(1, 2, w, cx))),
            )
            .child(heading("Transform", cx))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("trim", "Trim", false, cx, |this, w, cx| {
                        this.act_w(w, cx, |d| {
                            d.structural("Trim", sprite_format::edit::trim);
                        });
                        this.refit();
                    }))
                    .child(chip("rot-cw", "Rotate 90 CW", false, cx, |this, w, cx| {
                        this.act_w(w, cx, |d| {
                            d.structural("Rotate", |s| {
                                sprite_format::edit::rotate_sprite(s, true);
                                Ok(())
                            });
                        });
                        this.refit();
                    }))
                    .child(chip("rot-ccw", "Rotate 90 CCW", false, cx, |this, w, cx| {
                        this.act_w(w, cx, |d| {
                            d.structural("Rotate", |s| {
                                sprite_format::edit::rotate_sprite(s, false);
                                Ok(())
                            });
                        });
                        this.refit();
                    }))
                    .child(chip("flip-h", "Flip H", false, cx, |this, w, cx| this.flip_all(true, w, cx)))
                    .child(chip("flip-v", "Flip V", false, cx, |this, w, cx| this.flip_all(false, w, cx)))
                    .child(chip("cel-flip-h", "Flip cel H", false, cx, |this, _, cx| this.act(cx, |d| d.flip_cel(true))))
                    .child(chip("cel-flip-v", "Flip cel V", false, cx, |this, _, cx| this.act(cx, |d| d.flip_cel(false)))),
            )
            .child(heading("Pivot and units", cx))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("pv-c", "Centre", false, cx, |this, w, cx| this.set_pivot(0.5, 0.5, w, cx)))
                    .child(chip("pv-b", "Bottom centre", false, cx, |this, w, cx| this.set_pivot(0.5, 1.0, w, cx)))
                    .child(chip("pv-t", "Top left", false, cx, |this, w, cx| this.set_pivot(0.0, 0.0, w, cx))),
            )
            .child(stepper(
                "ppu",
                "Pixels/unit",
                format!("{ppu}"),
                cx,
                |this, w, cx| this.set_ppu(-1.0, w, cx),
                |this, w, cx| this.set_ppu(1.0, w, cx),
            ))
            .child(heading("Grid", cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.grid_w)))
                    .child(div().text_xs().child("x"))
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.grid_h))),
            )
            .child(heading("Canvas background", cx))
            .child(h_flex().gap_1().flex_wrap().children(
                [
                    ("None", None),
                    ("Dark", Some([24, 24, 28, 255])),
                    ("Light", Some([235, 235, 235, 255])),
                    ("Sky", Some([110, 170, 230, 255])),
                    ("Magenta", Some([255, 0, 255, 255])),
                ]
                .map(|(l, c)| {
                    chip(format!("bg-{l}"), l, bg == c, cx, move |this, w, cx| {
                        this.act_w(w, cx, |d| {
                            d.structural("Background", |s| {
                                s.background = c;
                                Ok(())
                            });
                        })
                    })
                }),
            ))
            .child(heading("Files", cx))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("save", "Save", false, cx, |this, _, cx| this.save(cx)))
                    .child(chip("export", "Export png, gif, atlas", false, cx, |this, _, cx| this.export_all(cx)))
                    .child(chip("import", "Import beside", false, cx, |this, w, cx| this.import_beside(w, cx))),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground.opacity(0.55))
                    .child("Saving also writes <name>.sheet.png beside the sprite. A Sprite Animator component uses it, so a sprite animates in the game as it does here."),
            )
    }

    fn scale_by(&mut self, mul: u32, div: u32, w: &mut Window, cx: &mut Cx) {
        let (nw, nh) = (
            (self.doc.sprite.width * mul / div).max(1),
            (self.doc.sprite.height * mul / div).max(1),
        );
        self.act_w(w, cx, |d| {
            d.structural("Scale sprite", |s| {
                sprite_format::edit::scale_sprite(s, nw, nh)
            });
        });
        self.refit();
    }

    fn set_pivot(&mut self, fx: f32, fy: f32, w: &mut Window, cx: &mut Cx) {
        let (sw, sh) = (self.doc.sprite.width as f32, self.doc.sprite.height as f32);
        self.act_w(w, cx, |d| {
            d.structural("Set pivot", |s| {
                s.pivot = [sw * fx, sh * fy];
                Ok(())
            });
        });
    }

    fn set_ppu(&mut self, delta: f32, w: &mut Window, cx: &mut Cx) {
        self.act_w(w, cx, |d| {
            d.structural("Pixels per unit", |s| {
                s.pixels_per_unit = (s.pixels_per_unit + delta).clamp(1.0, 1024.0);
                Ok(())
            });
        });
    }
}

#[allow(dead_code)]
fn _keep(_: fn([u8; 4]) -> gpui::Hsla) {
    let _ = bytes;
}
