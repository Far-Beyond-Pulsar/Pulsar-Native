//! The wheel's values, by what an author came to change.

use std::path::PathBuf;

use gpui::{
    AnyElement, App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Styled as _, Window, div,
};
use rust_i18n::t;
use ui::button::{Button, ButtonGroup, ButtonVariants as _};
use ui::menu::{PopupMenuExt as _, PopupMenuItem};
use ui::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use vehicles_assets::wheel::{Contact, SurfaceData};
use vehicles_assets::{Finding, Reference, WheelFile};

use super::WheelEditor;
use crate::common::chrome::{findings_at, section};
use crate::common::document::{Asset as _, Document};
use crate::common::fields::{NumberField, NumberSpec, row};
use crate::common::slot::{AssetSlot, open_button};

type Doc = Entity<Document<WheelFile>>;
type Field = NumberField<WheelFile>;

const MESHES: [&str; 5] = ["mesh", "fbx", "gltf", "glb", "obj"];
const SOUNDS: [&str; 4] = ["wav", "ogg", "mp3", "flac"];

/// The fields of one surface, by its name in the file.
struct SurfaceFields {
    name: String,
    grip: Field,
    rolling: Field,
    drag: Field,
}

pub(super) struct Inspector {
    size: Vec<Field>,
    grip: Vec<Field>,
    advanced: Vec<Field>,
    surfaces: Vec<SurfaceFields>,
    mesh: AssetSlot,
    skid: AssetSlot,
    show_advanced: bool,
    /// The field the bench last pointed at.
    pointed: Option<&'static str>,
}

fn number(
    field: &'static str,
    label: &'static str,
    range: [f64; 3],
    at: fn(&mut WheelFile) -> &mut f64,
) -> NumberSpec<WheelFile> {
    let get = move |file: &WheelFile| Some(*at(&mut file.clone()));
    NumberSpec::new(field, label, range, get, move |file, value| {
        *at(file) = value
    })
}

fn surface_number(
    name: &str,
    what: &str,
    label: &'static str,
    range: [f64; 3],
    at: fn(&mut SurfaceData) -> &mut f64,
) -> NumberSpec<WheelFile> {
    let (read, write) = (name.to_owned(), name.to_owned());
    NumberSpec::new(
        format!("surfaces.{name}.{what}"),
        label,
        range,
        move |file: &WheelFile| Some(*at(&mut file.surfaces.get(&read)?.clone())),
        move |file, value| {
            if let Some(on) = file.surfaces.get_mut(&write) {
                *at(on) = value;
            }
        },
    )
}

fn size() -> Vec<NumberSpec<WheelFile>> {
    vec![
        number("radius", "Vehicles.Wheel.Radius", [0.02, 5.0, 0.01], |f| {
            &mut f.radius
        })
        .shown("m", 1.0, 3),
        number("width", "Vehicles.Wheel.Width", [0.01, 5.0, 0.005], |f| {
            &mut f.width
        })
        .shown("mm", 1000.0, 0),
        number("mass", "Vehicles.Wheel.Mass", [0.1, 5000.0, 1.0], |f| {
            &mut f.mass
        })
        .shown("kg", 1.0, 1),
    ]
}

fn grip() -> Vec<NumberSpec<WheelFile>> {
    vec![
        number(
            "tire.grip[1]",
            "Vehicles.Wheel.Cornering",
            [0.0, 5.0, 0.05],
            |f| &mut f.tire.grip[1],
        ),
        number(
            "tire.grip[0]",
            "Vehicles.Wheel.Driving",
            [0.0, 5.0, 0.05],
            |f| &mut f.tire.grip[0],
        ),
        number(
            "tire.peak_angle",
            "Vehicles.Wheel.PeakAngle",
            [0.5, 45.0, 0.5],
            |f| &mut f.tire.peak_angle,
        )
        .shown("°", 1.0, 1),
        number(
            "tire.peak_slip",
            "Vehicles.Wheel.PeakSlip",
            [0.005, 1.0, 0.01],
            |f| &mut f.tire.peak_slip,
        )
        .shown("", 1.0, 3),
        number(
            "tire.slide",
            "Vehicles.Wheel.Slide",
            [0.0, 0.98, 0.05],
            |f| &mut f.tire.slide,
        )
        .shown("%", 100.0, 0),
    ]
}

fn advanced() -> Vec<NumberSpec<WheelFile>> {
    vec![
        number(
            "tire.load_sensitivity",
            "Vehicles.Wheel.LoadSensitivity",
            [0.0, 1.0, 0.01],
            |f| &mut f.tire.load_sensitivity,
        )
        .shown("%", 100.0, 0),
        number(
            "tire.reference_load",
            "Vehicles.Wheel.RatedLoad",
            [1.0, 1.0e6, 100.0],
            |f| &mut f.tire.reference_load,
        )
        .shown("N", 1.0, 0),
        number(
            "tire.relaxation",
            "Vehicles.Wheel.Relaxation",
            [0.01, 5.0, 0.05],
            |f| &mut f.tire.relaxation,
        )
        .shown("m", 1.0, 2),
        number(
            "tire.rolling_resistance",
            "Vehicles.Wheel.Rolling",
            [0.0, 1.0, 0.001],
            |f| &mut f.tire.rolling_resistance,
        )
        .shown("", 1.0, 3),
        number(
            "inertia",
            "Vehicles.Wheel.Inertia",
            [0.0, 1.0e5, 0.05],
            |f| &mut f.inertia,
        )
        .shown("kg·m²", 1.0, 2),
    ]
}

impl Inspector {
    pub fn new(
        doc: &Doc,
        root: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<WheelEditor>,
    ) -> Self {
        let mut fields = |specs: Vec<NumberSpec<WheelFile>>| -> Vec<Field> {
            let specs = specs.into_iter();
            specs
                .map(|spec| NumberField::new(doc, spec, window, cx))
                .collect()
        };
        let (size, grip, advanced) = (fields(size()), fields(grip()), fields(advanced()));
        let of = root.clone();
        let mesh = AssetSlot::new(
            "wheel-mesh",
            &MESHES,
            of,
            window,
            cx,
            |this: &mut WheelEditor, reference, cx| {
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Wheel.Mesh", "", cx, |file| {
                        file.mesh = Some(reference);
                    });
                });
            },
        );
        let skid = AssetSlot::new(
            "wheel-skid",
            &SOUNDS,
            root,
            window,
            cx,
            |this: &mut WheelEditor, reference: Reference, cx| {
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Wheel.Skid", "", cx, |file| {
                        file.tire.skid_asset = reference.hint;
                    });
                });
            },
        );
        Self {
            size,
            grip,
            advanced,
            surfaces: Vec::new(),
            mesh,
            skid,
            show_advanced: false,
            pointed: None,
        }
    }

    /// Marks `field` and puts the keyboard there.
    pub fn point_at(&mut self, field: &'static str, window: &mut Window, cx: &mut App) {
        self.pointed = Some(field);
        let is = |f: &&Field| f.field() == field;
        self.show_advanced |= self.advanced.iter().any(|f| is(&f));
        let mut fields = self.size.iter().chain(&self.grip).chain(&self.advanced);
        if let Some(found) = fields.find(is) {
            found.focus(window, cx);
        }
    }

    /// Makes fields for the surfaces the file has now.
    fn follow_surfaces(&mut self, doc: &Doc, window: &mut Window, cx: &mut Context<WheelEditor>) {
        let names: Vec<String> = doc.read(cx).value().surfaces.keys().cloned().collect();
        self.surfaces.retain(|row| names.contains(&row.name));
        for (i, name) in names.iter().enumerate() {
            if self.surfaces.get(i).is_some_and(|row| row.name == *name) {
                continue;
            }
            let mut field = |spec| NumberField::new(doc, spec, window, cx);
            let of = |what, label, range, at| surface_number(name, what, label, range, at);
            let row = SurfaceFields {
                name: name.clone(),
                grip: field(
                    of("grip", "Vehicles.Surface.Grip", [0.0, 5.0, 0.05], |on| {
                        &mut on.grip
                    })
                    .shown("×", 1.0, 2),
                ),
                rolling: field(
                    of(
                        "rolling",
                        "Vehicles.Surface.Rolling",
                        [0.0, 100.0, 0.5],
                        |on| &mut on.rolling,
                    )
                    .shown("×", 1.0, 1),
                ),
                drag: field(
                    of("drag", "Vehicles.Surface.Drag", [0.0, 1.0e5, 10.0], |on| {
                        &mut on.drag
                    })
                    .shown("N·s/m", 1.0, 0),
                ),
            };
            self.surfaces.insert(i, row);
        }
    }
}

/// What a surface is called: its physics material, else its name.
fn surface_label(name: &str, material: Option<&str>) -> String {
    if name == "default" {
        return t!("Vehicles.Surface.Default").to_string();
    }
    let file = material.and_then(|path| path.rsplit('/').next());
    let stem = file.and_then(|file| file.split('.').next());
    stem.unwrap_or(name).to_owned()
}

impl WheelEditor {
    pub(super) fn inspector_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let doc = self.doc.clone();
        self.inspector.follow_surfaces(&doc, window, cx);
        let file = doc.read(cx).value().clone();
        let open = doc.read(cx).is_open();
        let findings = if open { file.findings() } else { Vec::new() };
        let inspector = &self.inspector;
        let pointed = inspector.pointed;
        let rows = |fields: &[Field], window: &mut Window, cx: &mut Context<Self>| {
            let mut rows = Vec::new();
            for field in fields {
                let marked = pointed == Some(field.field());
                rows.push(field.row(&doc, marked, window, cx));
                rows.extend(findings_at(&findings, field.field(), cx));
            }
            rows
        };

        let mut size = rows(&inspector.size, window, cx);
        let mesh = file.mesh.as_ref().map_or("", |mesh| mesh.hint.as_str());
        let mesh = inspector.mesh.element(mesh, open, cx);
        size.push(wide_row(t!("Vehicles.Wheel.Mesh").to_string(), mesh));

        let mut grip = rows(&inspector.grip, window, cx);
        grip.extend(findings_at(&findings, "tire.grip", cx));

        let surfaces = self.surface_rows(&file, &findings, open, window, cx);

        let show = self.inspector.show_advanced;
        let toggle = Button::new("advanced")
            .debug_selector(|| "advanced".into())
            .ghost()
            .small()
            .icon(if show {
                IconName::ChevronDown
            } else {
                IconName::ChevronRight
            })
            .label(t!("Vehicles.Advanced").to_string())
            .on_click(cx.listener(|this, _, _, cx| {
                this.inspector.show_advanced = !this.inspector.show_advanced;
                cx.notify();
            }));
        let advanced = show.then(|| {
            let mut found = rows(&self.inspector.advanced, window, cx);
            found.push(note(t!("Vehicles.Wheel.InertiaNote").to_string(), cx));
            found.push(self.contact_row(&file.contact, open, cx));
            found.extend(findings_at(&findings, "contact", cx));
            let skid = &self.inspector.skid;
            let skid = skid.element(&file.tire.skid_asset, open, cx);
            found.push(wide_row(t!("Vehicles.Wheel.Skid").to_string(), skid));
            v_flex().gap_1().px_3().pb_3().children(found)
        });

        v_flex()
            .w_full()
            .child(section(t!("Vehicles.Wheel.Size").to_string(), size))
            .child(section(t!("Vehicles.Wheel.GripTitle").to_string(), grip))
            .child(section(t!("Vehicles.Surface.Title").to_string(), surfaces))
            .child(div().px_1().child(toggle))
            .children(advanced)
            .into_any_element()
    }

    fn contact_row(&self, contact: &Contact, open: bool, cx: &mut Context<Self>) -> AnyElement {
        let choices = [
            (Contact::Cylinder, t!("Vehicles.Wheel.ContactCylinder")),
            (Contact::Ray, t!("Vehicles.Wheel.ContactRay")),
        ];
        let buttons = choices.into_iter().enumerate().map(|(i, (kind, label))| {
            Button::new(("contact", i))
                .label(label.to_string())
                .selected(*contact == kind)
        });
        let group = ButtonGroup::new("contact")
            .outline()
            .xsmall()
            .disabled(!open)
            .children(buttons)
            .on_click(cx.listener(|this, chosen: &Vec<usize>, _, cx| {
                let ray = chosen.first() == Some(&1);
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Wheel.Contact", "", cx, |file| {
                        file.contact = if ray { Contact::Ray } else { Contact::Cylinder };
                    });
                });
            }));
        let label = t!("Vehicles.Wheel.Contact").to_string();
        row(label, false, group.into_any_element(), cx)
    }

    fn surface_rows(
        &self,
        file: &WheelFile,
        findings: &[Finding],
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let selected = self.chart.read(cx).surface.clone();
        let mut rows = Vec::new();
        for surface in &self.inspector.surfaces {
            let name = &surface.name;
            let on = selected.as_ref() == Some(name);
            let material = self.project.material_of(name).map(str::to_owned);
            let label = surface_label(name, material.as_deref());
            let path = material.map(|path| self.project.root.join(path));
            let pick = name.clone();
            let selector = format!("surface-{name}");
            let choose = Button::new(gpui::SharedString::from(selector.clone()))
                .debug_selector(move || selector)
                .ghost()
                .xsmall()
                .icon(if on {
                    IconName::CircleCheck
                } else {
                    IconName::Circle
                })
                .tooltip(t!("Vehicles.Surface.Show", name = label).to_string())
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = (!on).then(|| pick.clone());
                    this.select_surface(next, cx);
                }));
            rows.push(
                h_flex()
                    .w_full()
                    .gap_1()
                    .child(choose)
                    .child(div().flex_1().min_w_0().child(self.material_menu(
                        Some(name.clone()),
                        label,
                        file,
                        open,
                        cx,
                    )))
                    .child(open_button(format!("open-{name}"), path))
                    .child(surface.grip.input(&self.doc, 92.0, window, cx))
                    .into_any_element(),
            );
            rows.extend(findings_at(findings, surface.grip.field(), cx));
            if on {
                for field in [&surface.rolling, &surface.drag] {
                    rows.push(field.row(&self.doc, false, window, cx));
                }
            }
            for field in [&surface.rolling, &surface.drag] {
                rows.extend(findings_at(findings, field.field(), cx));
            }
        }
        let add = t!("Vehicles.Surface.Add").to_string();
        rows.push(self.material_menu(None, add, file, open, cx));
        rows.push(note(t!("Vehicles.Surface.Note").to_string(), cx));
        rows
    }

    /// The physics materials a surface can be: of `surface`, or of a new one.
    fn material_menu(
        &self,
        surface: Option<String>,
        label: String,
        file: &WheelFile,
        open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut free: Vec<(String, String)> = Vec::new();
        for (path, name) in &self.project.materials {
            let used = file.surfaces.contains_key(name) || free.iter().any(|(_, n)| n == name);
            if !used {
                free.push((surface_label(name, Some(path)), name.clone()));
            }
        }
        // Any wheel can say what every other ground is to it.
        if !file.surfaces.contains_key("default") && free.iter().all(|(_, n)| n != "default") {
            free.insert(0, (surface_label("default", None), "default".into()));
        }
        let id = format!("material-{}", surface.as_deref().unwrap_or("new"));
        let editor = cx.entity();
        Button::new(gpui::SharedString::from(id))
            .ghost()
            .xsmall()
            .label(label)
            .disabled(!open)
            .popup_menu(move |mut menu, _, _| {
                if free.is_empty() {
                    menu = menu.label(t!("Vehicles.Surface.NoMaterials").to_string());
                }
                for (label, name) in free.clone() {
                    let (editor, from) = (editor.clone(), surface.clone());
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        let (from, name) = (from.clone(), name.clone());
                        editor.update(cx, |this, cx| this.put_surface(from, Some(name), cx));
                    }));
                }
                if let Some(name) = surface.clone() {
                    let editor = editor.clone();
                    let remove = t!("Vehicles.Surface.Remove").to_string();
                    let item = PopupMenuItem::new(remove).on_click(move |_, _, cx| {
                        let name = name.clone();
                        editor.update(cx, |this, cx| this.put_surface(Some(name), None, cx));
                    });
                    menu = menu.separator().item(item);
                }
                menu.scrollable()
            })
            .into_any_element()
    }

    /// Makes surface `from` surface `to`: added without `from`, removed
    /// without `to`.
    pub(crate) fn put_surface(
        &mut self,
        from: Option<String>,
        to: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let was_shown = from.is_some() && self.chart.read(cx).surface == from;
        let next = to.clone();
        self.doc.update(cx, |doc, cx| {
            doc.edit("Vehicles.Surface.Title", "", cx, |file| {
                let data = from.and_then(|name| file.surfaces.remove(&name));
                if let Some(name) = to {
                    file.surfaces.insert(name, data.unwrap_or_default());
                }
            });
        });
        if was_shown {
            self.select_surface(next, cx);
        }
    }
}

fn note(text: String, cx: &App) -> AnyElement {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(text)
        .into_any_element()
}

/// A row whose control needs more room than a number does.
fn wide_row(label: String, control: AnyElement) -> AnyElement {
    h_flex()
        .w_full()
        .gap_2()
        .child(div().flex_none().text_sm().child(label))
        .child(div().flex_1().min_w_0().child(control))
        .into_any_element()
}
