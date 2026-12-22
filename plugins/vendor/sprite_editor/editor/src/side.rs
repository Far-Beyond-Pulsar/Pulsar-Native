//! The content of the editor's side panels: tool options, color, layers, animation tags,
//! slices and whole-sprite operations. The dock (`dock.rs`) puts each in a panel.

use crate::{
    panel::SpriteEditor,
    widgets::{bytes, chip, color, column, heading, icon_button, stepper, toggle, Cx},
};
use gpui::{prelude::FluentBuilder as _, *};
use rust_i18n::t;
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
        let mut c = column().child(heading(&crate::labels::tool(tool), cx));
        if draws {
            c = c
                .child(stepper(
                    "brush",
                    &t!("Sprite.Tool.Size").to_string(),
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
                            t!("Sprite.Tool.Round").to_string(),
                            s.shape == BrushShape::Round,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.settings.shape = BrushShape::Round),
                        ))
                        .child(chip(
                            "shape-square",
                            t!("Sprite.Tool.Square").to_string(),
                            s.shape == BrushShape::Square,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.settings.shape = BrushShape::Square),
                        )),
                )
                .child(heading(&t!("Sprite.Heading.Ink").to_string(), cx))
                .child(h_flex().gap_1().flex_wrap().children(InkKind::ALL.map(|k| {
                    chip(
                        format!("ink-{k:?}"),
                        crate::labels::ink(k),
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
                            &t!("Sprite.Tool.Amount").to_string(),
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
                .child(heading(&t!("Sprite.Heading.Drawing").to_string(), cx))
                .child(toggle(
                    "pp",
                    &t!("Sprite.Tool.PixelPerfect").to_string(),
                    s.pixel_perfect,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.pixel_perfect = v),
                ))
                .child(toggle(
                    "mx",
                    &t!("Sprite.Tool.MirrorH").to_string(),
                    s.mirror_x,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.mirror_x = v),
                ))
                .child(toggle(
                    "my",
                    &t!("Sprite.Tool.MirrorV").to_string(),
                    s.mirror_y,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.mirror_y = v),
                ))
                .child(toggle(
                    "tiled",
                    &t!("Sprite.Tool.Tiled").to_string(),
                    s.tiled,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.tiled = v),
                ));
        }
        if shapes {
            c = c.child(toggle(
                "filled",
                &t!("Sprite.Tool.Filled").to_string(),
                s.shape_filled,
                cx,
                |this, v, _, cx| this.act(cx, |d| d.settings.shape_filled = v),
            ));
        }
        if fills {
            c = c
                .child(heading(&t!("Sprite.Heading.FillWand").to_string(), cx))
                .child(stepper(
                    "tol",
                    &t!("Sprite.Tool.Tolerance").to_string(),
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
                    &t!("Sprite.Tool.Contiguous").to_string(),
                    s.contiguous,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.contiguous = v),
                ))
                .child(toggle(
                    "allsample",
                    &t!("Sprite.Tool.SampleAll").to_string(),
                    s.sample_all_layers,
                    cx,
                    |this, v, _, cx| this.act(cx, |d| d.settings.sample_all_layers = v),
                ));
        }
        if tool == Tool::Eyedropper {
            c = c.child(toggle(
                "allsample",
                &t!("Sprite.Tool.SampleAll").to_string(),
                s.sample_all_layers,
                cx,
                |this, v, _, cx| this.act(cx, |d| d.settings.sample_all_layers = v),
            ));
        }
        if selects {
            c = c
                .child(heading(&t!("Sprite.Heading.Selection").to_string(), cx))
                .child(
                    h_flex().gap_1().flex_wrap().children(
                        [
                            (
                                "Replace",
                                t!("Sprite.Select.Replace").to_string(),
                                Combine::Replace,
                            ),
                            ("Add", t!("Sprite.Select.Add").to_string(), Combine::Add),
                            (
                                "Subtract",
                                t!("Sprite.Select.Subtract").to_string(),
                                Combine::Subtract,
                            ),
                            (
                                "Intersect",
                                t!("Sprite.Select.Intersect").to_string(),
                                Combine::Intersect,
                            ),
                        ]
                        .map(|(id, l, m)| {
                            chip(
                                format!("sel-{id}"),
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
                        .child(chip(
                            "sel-all",
                            t!("Sprite.Select.All").to_string(),
                            false,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.select_all()),
                        ))
                        .child(chip(
                            "sel-none",
                            t!("Sprite.Select.None").to_string(),
                            false,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.deselect()),
                        ))
                        .child(chip(
                            "sel-inv",
                            t!("Sprite.Select.Invert").to_string(),
                            false,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.invert_selection()),
                        ))
                        .child(chip(
                            "sel-grow",
                            t!("Sprite.Select.Grow").to_string(),
                            false,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.grow_selection(1)),
                        ))
                        .child(chip(
                            "sel-shrink",
                            t!("Sprite.Select.Shrink").to_string(),
                            false,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.grow_selection(-1)),
                        ))
                        .child(chip(
                            "sel-fill",
                            t!("Sprite.History.Fill").to_string(),
                            false,
                            cx,
                            |this, _, cx| this.act(cx, |d| d.fill_selection()),
                        )),
                );
        }
        if !(draws || fills || selects || tool == Tool::Eyedropper) {
            c = c.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground.opacity(0.55))
                    .child(t!("Sprite.Tool.NoOptions").to_string()),
            );
        }
        c
    }

    // ── colors and palette ──────────────────────────────────────────────────

    pub(crate) fn tab_color(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let grid = self.palette_element(window, cx);
        column()
            .child(heading(&t!("Sprite.Heading.FgBg").to_string(), cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(ColorPicker::new(&self.fg_picker))
                    .child(chip(
                        "pal-swap-top",
                        t!("Sprite.Palette.Swap").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.act_w(w, cx, |d| std::mem::swap(&mut d.fg, &mut d.bg)),
                    ))
                    .child(ColorPicker::new(&self.bg_picker)),
            )
            .child(heading(&t!("Sprite.Heading.Palette").to_string(), cx))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground.opacity(0.55))
                    .child(t!("Sprite.Palette.Help").to_string()),
            )
            .child(grid)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "pal-add",
                        t!("Sprite.Palette.AddForeground").to_string(),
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
                        t!("Sprite.Palette.FromSprite").to_string(),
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
                        t!("Sprite.Palette.Ramp").to_string(),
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
                    .child(chip(
                        "pal-swap",
                        t!("Sprite.Palette.Swap").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.act_w(w, cx, |d| std::mem::swap(&mut d.fg, &mut d.bg)),
                    )),
            )
            .child(heading(&t!("Sprite.Heading.Presets").to_string(), cx))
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
            .child(heading(&t!("Sprite.History.ReplaceColor").to_string(), cx))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().size(px(18.0)).bg(color(self.doc.fg)).border_1())
                    .child(div().text_xs().child(t!("Sprite.Palette.To").to_string()))
                    .child(div().size(px(18.0)).bg(color(self.doc.bg)).border_1())
                    .child(chip(
                        "replace",
                        t!("Sprite.Palette.ReplaceInLayer").to_string(),
                        false,
                        cx,
                        |this, _, cx| {
                            let (a, b) = (this.doc.fg, this.doc.bg);
                            this.act(cx, |d| d.replace_color(a, b));
                        },
                    )),
            )
            .child(heading(&t!("Sprite.Heading.Adjust").to_string(), cx))
            .child(
                h_flex().gap_1().flex_wrap().children(
                    [
                        (
                            "Invert",
                            t!("Sprite.Select.Invert").to_string(),
                            Adjust::Invert,
                        ),
                        (
                            "Grayscale",
                            t!("Sprite.Menu.Grayscale").to_string(),
                            Adjust::Grayscale,
                        ),
                        (
                            "Hue +30",
                            t!("Sprite.Adjust.HueUp").to_string(),
                            Adjust::Hue(30.0),
                        ),
                        (
                            "Hue -30",
                            t!("Sprite.Adjust.HueDown").to_string(),
                            Adjust::Hue(-30.0),
                        ),
                        (
                            "Saturate",
                            t!("Sprite.Adjust.Saturate").to_string(),
                            Adjust::Saturation(1.25),
                        ),
                        (
                            "Desaturate",
                            t!("Sprite.Adjust.Desaturate").to_string(),
                            Adjust::Saturation(0.8),
                        ),
                        (
                            "Brighter",
                            t!("Sprite.Adjust.Brighter").to_string(),
                            Adjust::Brightness(0.08),
                        ),
                        (
                            "Darker",
                            t!("Sprite.Adjust.Darker").to_string(),
                            Adjust::Brightness(-0.08),
                        ),
                        (
                            "Contrast +",
                            t!("Sprite.Adjust.ContrastUp").to_string(),
                            Adjust::Contrast(1.2),
                        ),
                        (
                            "Contrast -",
                            t!("Sprite.Adjust.ContrastDown").to_string(),
                            Adjust::Contrast(0.85),
                        ),
                        (
                            "Posterize 4",
                            t!("Sprite.Adjust.Posterize").to_string(),
                            Adjust::Posterize(4),
                        ),
                        (
                            "Hard alpha",
                            t!("Sprite.Adjust.HardAlpha").to_string(),
                            Adjust::AlphaThreshold(128),
                        ),
                    ]
                    .map(|(id, l, a)| {
                        chip(format!("adj-{id}"), l, false, cx, move |this, _, cx| {
                            this.act(cx, |d| d.adjust_cel(a))
                        })
                    }),
                ),
            )
            .child(chip(
                "outline",
                t!("Sprite.Layer.OutlineForeground").to_string(),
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
                        &t!("Sprite.Layer.ShowHide").to_string(),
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
                        &t!("Sprite.Layer.LockUnlock").to_string(),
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
            .child(heading(&t!("Sprite.Panel.Layers").to_string(), cx))
            .child(list)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "l-new",
                        t!("Sprite.Layer.New").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.new_layer(w, cx),
                    ))
                    .child(chip(
                        "l-dup",
                        t!("Sprite.Button.Duplicate").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.duplicate_layer(w, cx),
                    ))
                    .child(chip(
                        "l-del",
                        t!("Sprite.History.Delete").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.delete_layer(w, cx),
                    ))
                    .child(chip(
                        "l-merge",
                        t!("Sprite.History.MergeDown").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.merge_down(w, cx),
                    ))
                    .child(chip(
                        "l-up",
                        t!("Sprite.Layer.Raise").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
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
                        },
                    ))
                    .child(chip(
                        "l-dn",
                        t!("Sprite.Layer.Lower").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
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
                        },
                    )),
            )
            .child(heading(&t!("Sprite.Heading.SelectedLayer").to_string(), cx))
            .child(TextInput::new(&self.inputs.layer_name).w_full())
            .child(stepper(
                "opacity",
                &t!("Sprite.Layer.Opacity").to_string(),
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
                &t!("Sprite.Layer.Blend").to_string(),
                crate::labels::blend(l.blend),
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
                &t!("Sprite.Layer.Reference").to_string(),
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
                                crate::labels::direction(t.direction)
                            )),
                    ),
            );
        }
        let mut c = column()
            .child(heading(&t!("Sprite.Heading.Tags").to_string(), cx))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.55))
                    .child(t!("Sprite.Tag.Help").to_string()),
            )
            .child(list)
            .child(
                h_flex()
                    .gap_1()
                    .child(chip(
                        "tag-add",
                        t!("Sprite.Tag.AddHere").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
                            let f = this.doc.frame;
                            this.act_w(w, cx, |d| {
                                d.structural("Add tag", |s| {
                                    s.add_tag(f, f);
                                    Ok(())
                                });
                            });
                            this.sel_tag = Some(this.doc.sprite.tags.len() - 1);
                            this.sync_inputs(w, cx);
                        },
                    ))
                    .child(chip(
                        "tag-del",
                        t!("Sprite.History.Delete").to_string(),
                        false,
                        cx,
                        move |this, w, cx| {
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
                        },
                    )),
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
                .child(heading(&t!("Sprite.Heading.SelectedTag").to_string(), cx))
                .child(TextInput::new(&self.inputs.tag_name).w_full())
                .child(stepper(
                    "tag-from",
                    &t!("Sprite.Tag.From").to_string(),
                    (t.from + 1).to_string(),
                    cx,
                    edit(|t, _| t.from = t.from.saturating_sub(1)),
                    edit(|t, last| t.from = (t.from + 1).min(t.to).min(last)),
                ))
                .child(stepper(
                    "tag-to",
                    &t!("Sprite.Tag.To").to_string(),
                    (t.to + 1).to_string(),
                    cx,
                    edit(|t, _| t.to = t.to.saturating_sub(1).max(t.from)),
                    edit(|t, last| t.to = (t.to + 1).min(last)),
                ))
                .child(stepper(
                    "tag-dir",
                    &t!("Sprite.Tag.Direction").to_string(),
                    crate::labels::direction(t.direction),
                    cx,
                    edit(|t, _| t.direction = cycle(&Direction::ALL, t.direction, -1)),
                    edit(|t, _| t.direction = cycle(&Direction::ALL, t.direction, 1)),
                ))
                .child(stepper(
                    "tag-rep",
                    &t!("Sprite.Tag.Repeat").to_string(),
                    if t.repeat == 0 {
                        t!("Sprite.Tag.Forever").to_string()
                    } else {
                        t.repeat.to_string()
                    },
                    cx,
                    edit(|t, _| t.repeat = t.repeat.saturating_sub(1)),
                    edit(|t, _| t.repeat = (t.repeat + 1).min(99)),
                ));
        }
        c.child(heading(&t!("Sprite.Heading.Timing").to_string(), cx))
            .child(chip(
                "dur-all",
                t!("Sprite.Tag.DurationAll").to_string(),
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
                                crate::labels::slice_kind(sl.kind),
                                sl.rect[2],
                                sl.rect[3]
                            )),
                    ),
            );
        }
        let mut c = column()
            .child(heading(&t!("Sprite.Panel.Slices").to_string(), cx))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.55))
                    .child(t!("Sprite.Slice.Help").to_string()),
            )
            .child(list)
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "sl-sel",
                        t!("Sprite.Slice.FromSelection").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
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
                        },
                    ))
                    .child(chip(
                        "sl-del",
                        t!("Sprite.History.Delete").to_string(),
                        false,
                        cx,
                        move |this, w, cx| {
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
                        },
                    )),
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
                .child(heading(&t!("Sprite.Heading.SelectedSlice").to_string(), cx))
                .child(TextInput::new(&self.inputs.slice_name).w_full())
                .child(stepper(
                    "sl-kind",
                    &t!("Sprite.Slice.Kind").to_string(),
                    crate::labels::slice_kind(sl.kind),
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
                    &t!("Sprite.Field.Width").to_string(),
                    sl.rect[2].to_string(),
                    cx,
                    edit(|s| s.rect[2] = (s.rect[2] - 1).max(1)),
                    edit(|s| s.rect[2] += 1),
                ))
                .child(stepper(
                    "sl-h",
                    &t!("Sprite.Field.Height").to_string(),
                    sl.rect[3].to_string(),
                    cx,
                    edit(|s| s.rect[3] = (s.rect[3] - 1).max(1)),
                    edit(|s| s.rect[3] += 1),
                ))
                .child(toggle(
                    "sl-nine",
                    &t!("Sprite.Slice.NineBorders").to_string(),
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
                for (k, name) in [
                    t!("Sprite.Edge.Left").to_string(),
                    t!("Sprite.Edge.Top").to_string(),
                    t!("Sprite.Edge.Right").to_string(),
                    t!("Sprite.Edge.Bottom").to_string(),
                ]
                .into_iter()
                .enumerate()
                {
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
                        &name,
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
            .child(heading(&t!("Sprite.Heading.CanvasSize").to_string(), cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .w(px(70.0))
                            .child(TextInput::new(&self.inputs.canvas_w)),
                    )
                    .child(div().text_xs().child("x"))
                    .child(
                        div()
                            .w(px(70.0))
                            .child(TextInput::new(&self.inputs.canvas_h)),
                    ),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(anchor_grid)
                    .child(chip(
                        "canvas-apply",
                        t!("Sprite.History.ResizeCanvas").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
                            if let Some((nw, nh)) =
                                this.size_fields(&this.inputs.canvas_w, &this.inputs.canvas_h, cx)
                            {
                                let a = this.anchor;
                                this.act_w(w, cx, |d| {
                                    d.structural("Resize canvas", |s| {
                                        sprite_format::edit::resize_canvas(s, nw, nh, a)
                                    });
                                });
                                this.refit();
                            }
                        },
                    )),
            )
            .child(heading(&t!("Sprite.Heading.Scale").to_string(), cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .w(px(70.0))
                            .child(TextInput::new(&self.inputs.scale_w)),
                    )
                    .child(div().text_xs().child("x"))
                    .child(
                        div()
                            .w(px(70.0))
                            .child(TextInput::new(&self.inputs.scale_h)),
                    )
                    .child(chip(
                        "scale-apply",
                        t!("Sprite.Heading.Scale").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
                            if let Some((nw, nh)) =
                                this.size_fields(&this.inputs.scale_w, &this.inputs.scale_h, cx)
                            {
                                this.act_w(w, cx, |d| {
                                    d.structural("Scale sprite", |s| {
                                        sprite_format::edit::scale_sprite(s, nw, nh)
                                    });
                                });
                                this.refit();
                            }
                        },
                    )),
            )
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip("x2", "x2", false, cx, |this, w, cx| {
                        this.scale_by(2, 1, w, cx)
                    }))
                    .child(chip("x3", "x3", false, cx, |this, w, cx| {
                        this.scale_by(3, 1, w, cx)
                    }))
                    .child(chip("x4", "x4", false, cx, |this, w, cx| {
                        this.scale_by(4, 1, w, cx)
                    }))
                    .child(chip("d2", "/2", false, cx, |this, w, cx| {
                        this.scale_by(1, 2, w, cx)
                    })),
            )
            .child(heading(&t!("Sprite.Heading.Transform").to_string(), cx))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "trim",
                        t!("Sprite.History.Trim").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Trim", sprite_format::edit::trim);
                            });
                            this.refit();
                        },
                    ))
                    .child(chip(
                        "rot-cw",
                        t!("Sprite.Transform.RotateCw").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Rotate", |s| {
                                    sprite_format::edit::rotate_sprite(s, true);
                                    Ok(())
                                });
                            });
                            this.refit();
                        },
                    ))
                    .child(chip(
                        "rot-ccw",
                        t!("Sprite.Transform.RotateCcw").to_string(),
                        false,
                        cx,
                        |this, w, cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Rotate", |s| {
                                    sprite_format::edit::rotate_sprite(s, false);
                                    Ok(())
                                });
                            });
                            this.refit();
                        },
                    ))
                    .child(chip(
                        "flip-h",
                        t!("Sprite.Transform.FlipH").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.flip_all(true, w, cx),
                    ))
                    .child(chip(
                        "flip-v",
                        t!("Sprite.Transform.FlipV").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.flip_all(false, w, cx),
                    ))
                    .child(chip(
                        "cel-flip-h",
                        t!("Sprite.Transform.FlipCelH").to_string(),
                        false,
                        cx,
                        |this, _, cx| this.act(cx, |d| d.flip_cel(true)),
                    ))
                    .child(chip(
                        "cel-flip-v",
                        t!("Sprite.Transform.FlipCelV").to_string(),
                        false,
                        cx,
                        |this, _, cx| this.act(cx, |d| d.flip_cel(false)),
                    )),
            )
            .child(heading(&t!("Sprite.Heading.Pivot").to_string(), cx))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "pv-c",
                        t!("Sprite.Pivot.Centre").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.set_pivot(0.5, 0.5, w, cx),
                    ))
                    .child(chip(
                        "pv-b",
                        t!("Sprite.Pivot.BottomCentre").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.set_pivot(0.5, 1.0, w, cx),
                    ))
                    .child(chip(
                        "pv-t",
                        t!("Sprite.Pivot.TopLeft").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.set_pivot(0.0, 0.0, w, cx),
                    )),
            )
            .child(stepper(
                "ppu",
                &t!("Sprite.Pivot.PixelsPerUnit").to_string(),
                format!("{ppu}"),
                cx,
                |this, w, cx| this.set_ppu(-1.0, w, cx),
                |this, w, cx| this.set_ppu(1.0, w, cx),
            ))
            .child(heading(&t!("Sprite.View.Grid").to_string(), cx))
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.grid_w)))
                    .child(div().text_xs().child("x"))
                    .child(div().w(px(70.0)).child(TextInput::new(&self.inputs.grid_h))),
            )
            .child(heading(&t!("Sprite.Heading.Background").to_string(), cx))
            .child(
                h_flex().gap_1().flex_wrap().children(
                    [
                        ("None", t!("Sprite.Background.None").to_string(), None),
                        (
                            "Dark",
                            t!("Sprite.Background.Dark").to_string(),
                            Some([24, 24, 28, 255]),
                        ),
                        (
                            "Light",
                            t!("Sprite.Background.Light").to_string(),
                            Some([235, 235, 235, 255]),
                        ),
                        (
                            "Sky",
                            t!("Sprite.Background.Sky").to_string(),
                            Some([110, 170, 230, 255]),
                        ),
                        (
                            "Magenta",
                            t!("Sprite.Background.Magenta").to_string(),
                            Some([255, 0, 255, 255]),
                        ),
                    ]
                    .map(|(id, l, c)| {
                        chip(format!("bg-{id}"), l, bg == c, cx, move |this, w, cx| {
                            this.act_w(w, cx, |d| {
                                d.structural("Background", |s| {
                                    s.background = c;
                                    Ok(())
                                });
                            })
                        })
                    }),
                ),
            )
            .child(heading(&t!("Sprite.Heading.Files").to_string(), cx))
            .child(
                h_flex()
                    .gap_1()
                    .flex_wrap()
                    .child(chip(
                        "save",
                        t!("Sprite.Menu.Save").to_string(),
                        false,
                        cx,
                        |this, _, cx| this.save(cx),
                    ))
                    .child(chip(
                        "export",
                        t!("Sprite.Files.Export").to_string(),
                        false,
                        cx,
                        |this, _, cx| this.export_all(cx),
                    ))
                    .child(chip(
                        "import",
                        t!("Sprite.Files.ImportBeside").to_string(),
                        false,
                        cx,
                        |this, w, cx| this.import_beside(w, cx),
                    )),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().foreground.opacity(0.55))
                    .child(t!("Sprite.Files.SheetHelp").to_string()),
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
