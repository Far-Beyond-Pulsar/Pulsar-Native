//! The engine's values, by what an author came to change.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _, Window, div,
};
use rust_i18n::t;
use ui::button::{Button, ButtonGroup, ButtonVariants as _};
use ui::{Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use vehicles_assets::EngineFile;
use vehicles_assets::engine::{ClutchData, EngineKind, ShiftMode};

use super::EngineEditor;
use crate::common::chrome::{findings_at, section};
use crate::common::document::{Asset as _, Document};
use crate::common::fields::{self, NumberField, NumberSpec, note, row, wide_row};
use crate::common::slot::{AssetSlot, SOUNDS};

type Doc = Entity<Document<EngineFile>>;
type Field = NumberField<EngineFile>;
type Spec = NumberSpec<EngineFile>;

/// A gearbox has no more.
const MOST_GEARS: usize = 20;

pub(super) struct Inspector {
    gears: Vec<Field>,
    reverse: Vec<Field>,
    shifts: Vec<Field>,
    speeds: Vec<Field>,
    advanced: Vec<Field>,
    sound: AssetSlot,
    shift_sound: AssetSlot,
    show_advanced: bool,
    /// The field the bench last pointed at.
    pointed: Option<&'static str>,
}

/// A value every engine has.
fn number(
    field: &'static str,
    label: &'static str,
    range: [f64; 3],
    at: fn(&mut EngineFile) -> &mut f64,
) -> Spec {
    let get = move |file: &EngineFile| Some(*at(&mut file.clone()));
    NumberSpec::new(field, label, range, get, move |file, value| {
        *at(file) = value
    })
}

/// A value only some have.
fn only(spec: Spec, when: fn(&EngineFile) -> bool) -> Spec {
    let get = spec.get.clone();
    Spec {
        get: std::rc::Rc::new(move |file| get(file).filter(|_| when(file))),
        ..spec
    }
}

fn burns(file: &EngineFile) -> bool {
    !file.is_electric()
}

fn shifts_itself(file: &EngineFile) -> bool {
    file.gearbox.mode == ShiftMode::Automatic
}

fn gear(i: usize) -> Spec {
    let spec = NumberSpec::new(
        format!("gearbox.ratios[{i}]"),
        "Vehicles.Engine.Gear",
        [0.05, 50.0, 0.05],
        move |file: &EngineFile| file.gearbox.ratios.get(i).copied(),
        move |file, value| {
            if let Some(gear) = file.gearbox.ratios.get_mut(i) {
                *gear = value;
            }
        },
    );
    spec.numbered(i + 1, "Vehicles.Engine.GearRatio")
}

fn reverse(i: usize, of: usize) -> Spec {
    let several = of > 1;
    let label = if several {
        "Vehicles.Engine.ReverseGear"
    } else {
        "Vehicles.Engine.Reverse"
    };
    let spec = NumberSpec::new(
        format!("gearbox.reverse[{i}]"),
        label,
        [0.05, 50.0, 0.1],
        move |file: &EngineFile| file.gearbox.reverse.get(i).copied(),
        move |file, value| {
            if let Some(gear) = file.gearbox.reverse.get_mut(i) {
                *gear = value;
            }
        },
    );
    spec.numbered(i + 1, "Vehicles.Engine.Reverse")
}

fn shifts() -> Vec<Spec> {
    let time = number(
        "gearbox.shift_time",
        "Vehicles.Engine.ShiftTime",
        [0.0, 5.0, 0.05],
        |f| &mut f.gearbox.shift_time,
    );
    vec![time.shown("s", 1.0, 2)]
}

fn speeds() -> Vec<Spec> {
    const RPM: [f64; 3] = [0.0, 1.0e5, 100.0];
    let idle = number("idle", "Vehicles.Engine.Idle", [0.0, 1.0e4, 50.0], |f| {
        &mut f.idle
    });
    let red_line = number(
        "red_line",
        "Vehicles.Engine.RedLine",
        [100.0, 1.0e5, 100.0],
        |f| &mut f.red_line,
    );
    let gentle = number("gearbox.eco_rpm", "Vehicles.Engine.ShiftGentle", RPM, |f| {
        &mut f.gearbox.eco_rpm
    });
    let full = number("gearbox.power_rpm", "Vehicles.Engine.ShiftFull", RPM, |f| {
        &mut f.gearbox.power_rpm
    });
    let all = [
        only(idle, burns),
        red_line,
        only(gentle, shifts_itself),
        only(full, shifts_itself),
    ];
    all.map(|spec| spec.shown("RPM", 1.0, 0)).into()
}

fn clutch(
    field: &'static str,
    label: &'static str,
    range: [f64; 3],
    at: fn(&mut ClutchData) -> &mut f64,
) -> Spec {
    let spec = NumberSpec::new(
        field,
        label,
        range,
        // One that is not in the file is simulated as the usual one.
        move |file: &EngineFile| Some(*at(&mut file.clutch.clone().unwrap_or_default())),
        move |file, value| *at(file.clutch.get_or_insert_with(ClutchData::default)) = value,
    );
    only(spec, burns)
}

fn advanced() -> Vec<Spec> {
    vec![
        number(
            "inertia",
            "Vehicles.Engine.Inertia",
            [0.001, 1.0e4, 0.02],
            |f| &mut f.inertia,
        )
        .shown("kg·m²", 1.0, 3),
        number(
            "drag[0]",
            "Vehicles.Engine.DragFixed",
            [0.0, 1.0e5, 2.0],
            |f| &mut f.drag[0],
        )
        .shown("N·m", 1.0, 1),
        number(
            "drag[1]",
            "Vehicles.Engine.DragRising",
            [0.0, 100.0, 0.002],
            |f| &mut f.drag[1],
        )
        .shown("N·m", 1.0, 4),
        number(
            "gearbox.efficiency",
            "Vehicles.Engine.Efficiency",
            [0.01, 1.0, 0.01],
            |f| &mut f.gearbox.efficiency,
        )
        .shown("%", 100.0, 0),
        only(
            number(
                "gearbox.hold_time",
                "Vehicles.Engine.HoldTime",
                [0.0, 30.0, 0.1],
                |f| &mut f.gearbox.hold_time,
            ),
            shifts_itself,
        )
        .shown("s", 1.0, 1),
        only(
            number("stall", "Vehicles.Engine.Stall", [0.0, 1.0e4, 50.0], |f| {
                &mut f.stall
            }),
            burns,
        )
        .shown("RPM", 1.0, 0),
        clutch(
            "clutch.torque",
            "Vehicles.Engine.ClutchTorque",
            [1.0, 1.0e6, 10.0],
            |clutch| &mut clutch.torque,
        )
        .shown("N·m", 1.0, 0),
        clutch(
            "clutch.engage_time",
            "Vehicles.Engine.ClutchTime",
            [0.0, 10.0, 0.05],
            |clutch| &mut clutch.engage_time,
        )
        .shown("s", 1.0, 2),
        NumberSpec::new(
            "sound.rpm",
            "Vehicles.Engine.RecordedAt",
            [1.0, 1.0e5, 100.0],
            |file: &EngineFile| {
                let sound = file.sound.as_ref();
                Some(sound.filter(|sound| !sound.sound_asset.is_empty())?.rpm)
            },
            |file, value| {
                if let Some(sound) = &mut file.sound {
                    sound.rpm = value;
                }
            },
        )
        .shown("RPM", 1.0, 0),
    ]
}

impl Inspector {
    pub fn new(
        doc: &Doc,
        root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<EngineEditor>,
    ) -> Self {
        let mut fields = |specs: Vec<Spec>| -> Vec<Field> {
            let specs = specs.into_iter();
            specs
                .map(|spec| NumberField::new(doc, spec, window, cx))
                .collect()
        };
        let (shifts, speeds) = (fields(shifts()), fields(speeds()));
        let advanced = fields(advanced());
        let of = root.clone();
        let sound = AssetSlot::new(
            "engine-sound",
            &SOUNDS,
            of,
            window,
            cx,
            |this: &mut EngineEditor, picked, cx| {
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Engine.Sound", "", cx, |file| {
                        let sound = file.sound.get_or_insert_with(Default::default);
                        sound.sound_asset = picked.hint;
                    });
                });
            },
        );
        let shift_sound = AssetSlot::new(
            "shift-sound",
            &SOUNDS,
            root,
            window,
            cx,
            |this: &mut EngineEditor, picked, cx| {
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Engine.ShiftSound", "", cx, |file| {
                        file.gearbox.shift_asset = picked.hint;
                    });
                });
            },
        );
        Self {
            gears: Vec::new(),
            reverse: Vec::new(),
            shifts,
            speeds,
            advanced,
            sound,
            shift_sound,
            show_advanced: false,
            pointed: None,
        }
    }

    /// Marks `field` and puts the keyboard there.
    pub fn point_at(&mut self, field: &'static str, window: &mut Window, cx: &mut App) {
        self.pointed = Some(field);
        let mut fields = self.gears.iter().chain(&self.shifts).chain(&self.speeds);
        if let Some(found) = fields.find(|f| f.field() == field) {
            found.focus(window, cx);
        }
    }

    /// Makes fields for the gears the file has now.
    fn follow_gears(&mut self, doc: &Doc, window: &mut Window, cx: &mut Context<EngineEditor>) {
        let gears = &doc.read(cx).value().gearbox;
        let (forward, back) = (gears.ratios.len(), gears.reverse.len());
        self.gears.truncate(forward);
        for i in self.gears.len()..forward {
            self.gears.push(NumberField::new(doc, gear(i), window, cx));
        }
        // One reverse gear and several are named differently.
        if self.reverse.len() != back {
            let made = (0..back).map(|i| NumberField::new(doc, reverse(i, back), window, cx));
            self.reverse = made.collect();
        }
    }
}

impl EngineEditor {
    pub(super) fn inspector_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let doc = self.doc.clone();
        self.inspector.follow_gears(&doc, window, cx);
        let file = doc.read(cx).value().clone();
        let open = doc.read(cx).is_open();
        let findings = if open { file.findings() } else { Vec::new() };
        let inspector = &self.inspector;
        let (pointed, show) = (inspector.pointed, inspector.show_advanced);
        let rows = |fields: &[Field], window: &mut Window, cx: &mut Context<Self>| {
            fields::rows(fields, &doc, &findings, pointed, window, cx)
        };

        let mut gears = vec![self.mode_row(&file.gearbox.mode, open, cx)];
        gears.extend(findings_at(&findings, "gearbox.mode", cx));
        gears.extend(rows(&inspector.gears, window, cx));
        gears.extend(findings_at(&findings, "gearbox.ratios", cx));
        gears.push(self.gear_count(file.gearbox.ratios.len(), open, cx));
        gears.extend(rows(&inspector.reverse, window, cx));
        gears.extend(findings_at(&findings, "gearbox.reverse", cx));
        gears.extend(rows(&inspector.shifts, window, cx));

        let speeds = rows(&inspector.speeds, window, cx);

        let sound = file.sound.as_ref().map_or("", |sound| &sound.sound_asset);
        let sound = inspector.sound.element(sound, open, cx);
        let sound = wide_row(t!("Vehicles.Engine.Sound").to_string(), sound);

        let toggle = fields::advanced_button(show, cx, |this: &mut Self| {
            this.inspector.show_advanced = !this.inspector.show_advanced;
        });
        let advanced = show.then(|| {
            let mut found = vec![self.kind_row(&file.kind, open, cx)];
            found.extend(findings_at(&findings, "kind", cx));
            found.extend(rows(&inspector.advanced, window, cx));
            let shift = &file.gearbox.shift_asset;
            let shift = inspector.shift_sound.element(shift, open, cx);
            found.push(wide_row(
                t!("Vehicles.Engine.ShiftSound").to_string(),
                shift,
            ));
            found.push(note(t!("Vehicles.Engine.AdvancedNote").to_string(), cx));
            v_flex().gap_1().px_3().pb_3().children(found)
        });

        v_flex()
            .w_full()
            .child(section(t!("Vehicles.Engine.Gears").to_string(), gears))
            .child(section(t!("Vehicles.Engine.Speeds").to_string(), speeds))
            .child(section(
                t!("Vehicles.Engine.SoundTitle").to_string(),
                [sound],
            ))
            .child(div().px_1().child(toggle))
            .children(advanced)
            .into_any_element()
    }

    fn mode_row(&self, mode: &ShiftMode, open: bool, cx: &mut Context<Self>) -> AnyElement {
        const MODES: [(ShiftMode, &str); 3] = [
            (ShiftMode::Automatic, "Vehicles.Engine.Automatic"),
            (ShiftMode::Sequential, "Vehicles.Engine.Sequential"),
            (ShiftMode::Manual, "Vehicles.Engine.Manual"),
        ];
        let buttons = MODES.into_iter().enumerate().map(|(i, (kind, label))| {
            Button::new(("mode", i))
                .debug_selector(move || format!("mode-{i}"))
                .label(t!(label).to_string())
                .selected(*mode == kind)
        });
        let group = ButtonGroup::new("mode")
            .outline()
            .xsmall()
            .disabled(!open)
            .children(buttons)
            .on_click(cx.listener(|this, chosen: &Vec<usize>, _, cx| {
                let chosen = chosen.first().and_then(|i| MODES.into_iter().nth(*i));
                let Some((mode, _)) = chosen else { return };
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Engine.Shifting", "", cx, |file| {
                        file.gearbox.mode = mode;
                    });
                });
            }));
        let label = t!("Vehicles.Engine.Shifting").to_string();
        // Three words do not fit beside a label in every language.
        v_flex()
            .w_full()
            .gap_1()
            .child(div().text_sm().child(label))
            .child(group)
            .into_any_element()
    }

    fn kind_row(&self, kind: &EngineKind, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let choices = [
            (EngineKind::Combustion, t!("Vehicles.Engine.Combustion")),
            (EngineKind::Electric, t!("Vehicles.Engine.Electric")),
        ];
        let buttons = choices.into_iter().enumerate().map(|(i, (word, label))| {
            Button::new(("kind", i))
                .debug_selector(move || format!("kind-{i}"))
                .label(label.to_string())
                .selected(*kind == word)
        });
        let group = ButtonGroup::new("kind")
            .outline()
            .xsmall()
            .disabled(!open)
            .children(buttons)
            .on_click(cx.listener(|this, chosen: &Vec<usize>, _, cx| {
                let electric = chosen.first() == Some(&1);
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Engine.Kind", "", cx, |file| {
                        file.kind = if electric {
                            EngineKind::Electric
                        } else {
                            EngineKind::Combustion
                        };
                    });
                });
            }));
        let label = t!("Vehicles.Engine.Kind").to_string();
        row(label, false, group.into_any_element(), cx)
    }

    /// Adds a gear above the top one, or takes the top one away.
    fn gear_count(&self, gears: usize, open: bool, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .gap_1()
            .child(
                Button::new("add-gear")
                    .debug_selector(|| "add-gear".into())
                    .ghost()
                    .xsmall()
                    .label(t!("Vehicles.Engine.AddGear").to_string())
                    .disabled(!open || gears >= MOST_GEARS)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.doc.update(cx, |doc, cx| {
                            doc.edit("Vehicles.Engine.AddGear", "", cx, |file| {
                                let gears = &mut file.gearbox.ratios;
                                // As far above the top gear as that is above
                                // the one before.
                                let top = gears.last().copied().unwrap_or(1.0);
                                let before = gears.iter().rev().nth(1).copied();
                                let share = before.map_or(0.75, |before| top / before);
                                let next = top * share.clamp(0.5, 0.95);
                                gears.push((next * 100.0).round() / 100.0);
                            });
                        });
                    })),
            )
            .child(
                Button::new("remove-gear")
                    .debug_selector(|| "remove-gear".into())
                    .ghost()
                    .xsmall()
                    .label(t!("Vehicles.Engine.RemoveGear").to_string())
                    .disabled(!open || gears < 2)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.doc.update(cx, |doc, cx| {
                            doc.edit("Vehicles.Engine.RemoveGear", "", cx, |file| {
                                file.gearbox.ratios.pop();
                            });
                        });
                    })),
            )
            .into_any_element()
    }
}
