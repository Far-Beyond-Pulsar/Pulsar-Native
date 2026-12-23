//! The Wheel editor (`.vwheel`): the tire's grip as a curve, the wheel at its
//! size, and what a change does to the car it is on.

mod chart;
mod inspector;

use std::path::PathBuf;
use std::sync::Arc;

use glam::Vec3;
use gpui::{
    App, AppContext as _, Context, Entity, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, ParentElement as _, Render, SharedString,
    Styled as _, Subscription, Task, Window, div,
};
use plugin_editor_api::{Redo, Undo, UndoService};
use rust_i18n::t;
use ui::button::{Button, ButtonGroup, ButtonVariants as _};
use ui::confirm::ConfirmHost;
use ui::dock::{Panel, PanelEvent};
use ui::menu::{PopupMenuExt as _, PopupMenuItem};
use ui::{ActiveTheme as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex};
use vehicles_assets::{Document as _, WheelFile};
use vehicles_sim::bench::Outcome;

use crate::common::bench::{Bench, BenchEvent, Drive, Part, TestCar, Try};
use crate::common::chrome;
use crate::common::document::Document;
use crate::common::project::{self, Project};
use crate::common::shell::{Shell, Width};
use crate::common::viewport::{Look, Prop, Stage, Viewport};

pub(crate) use chart::{GripChart, Way};
use inspector::Inspector;

/// The editor's id: tabs are restored by it.
pub const EDITOR: &str = "vehicle-wheel-editor";

/// What the middle shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Grip(Way),
    /// The wheel's mesh with its size around it.
    Size,
}

const VIEWS: [(View, &str); 3] = [
    (View::Grip(Way::Cornering), "Vehicles.Wheel.ViewCornering"),
    (View::Grip(Way::Driving), "Vehicles.Wheel.ViewDriving"),
    (View::Size, "Vehicles.Wheel.ViewSize"),
];

/// The wheel's own values that move a result. What only the vehicle can change
/// (its springs, its mass) is not here.
fn tries(drive: &Drive) -> &'static [Try] {
    const CORNERING: Try = Try {
        label: "Vehicles.Wheel.Cornering",
        field: "tire.grip[1]",
    };
    const DRIVING: Try = Try {
        label: "Vehicles.Wheel.Driving",
        field: "tire.grip[0]",
    };
    const SLIDE: Try = Try {
        label: "Vehicles.Wheel.Slide",
        field: "tire.slide",
    };
    match drive.run.outcome {
        Outcome::Corner { .. } => &[CORNERING],
        Outcome::Brake { .. } => &[DRIVING, SLIDE],
        Outcome::Launch { .. } | Outcome::Hill { .. } => &[DRIVING],
        Outcome::Jump { .. } => &[],
    }
}

/// The wheel standing on the ground, its axle along the vehicle's right.
fn stage(file: &WheelFile) -> Stage {
    let mut file = file.clone();
    file.repair();
    let (radius, width) = (file.radius as f32, file.width as f32);
    let centre = Vec3::new(0.0, radius, 0.0);
    let mesh = file.mesh.filter(|mesh| !mesh.is_empty());
    let prop = match mesh {
        Some(mesh) => Prop {
            look: Look::Mesh(mesh),
            position: centre,
            rotation: Vec3::ZERO,
            scale: Vec3::ONE,
        },
        None => Prop {
            look: Look::Cylinder,
            position: centre,
            rotation: Vec3::new(0.0, 0.0, 90.0),
            scale: Vec3::new(2.0 * radius, width, 2.0 * radius),
        },
    };
    const SIDES: usize = 48;
    let rim = |i: usize, side: f32| {
        let (sin, cos) = (i as f32 / SIDES as f32 * std::f32::consts::TAU).sin_cos();
        centre + Vec3::new(side * width * 0.5, sin * radius, cos * radius)
    };
    let mut guides = Vec::new();
    for i in 0..SIDES {
        guides.extend([-1.0, 1.0].map(|side| [rim(i, side), rim(i + 1, side)]));
        if i % (SIDES / 4) == 0 {
            guides.push([rim(i, -1.0), rim(i, 1.0)]);
        }
    }
    Stage {
        props: vec![prop],
        guides,
        centre,
        radius: radius.hypot(width * 0.5),
    }
}

pub struct WheelEditor {
    pub(crate) doc: Entity<Document<WheelFile>>,
    pub(crate) bench: Entity<Bench>,
    pub(crate) chart: Entity<GripChart>,
    pub(crate) viewport: Entity<Viewport>,
    inspector: Inspector,
    project: Arc<Project>,
    pub(crate) view: View,
    /// Its tab is in front.
    active: bool,
    /// Which reading of the file the bench has as "before".
    loads: usize,
    width: Width,
    confirm: ConfirmHost,
    focus: FocusHandle,
    _project: Option<Task<()>>,
    _changes: [Subscription; 2],
}

impl WheelEditor {
    /// `origin` is the package that registered the editor: it owns the view's
    /// renderer.
    pub fn new(
        path: PathBuf,
        root: Option<PathBuf>,
        undo: Option<&UndoService>,
        origin: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let relative = Project::relative(root.as_deref(), &path);
        let doc = cx.new(|cx| Document::open(path.clone(), undo, cx));
        let bench = cx.new(|_| Bench::new(Part::Wheel, relative.clone(), tries));
        let chart = cx.new(|cx| GripChart::new(doc.clone(), bench.clone(), cx));
        let viewport = cx.new(|cx| Viewport::new(origin, root.clone(), &relative, cx));
        let on_edit = cx.observe_in(&doc, window, |this, _, _, cx| this.edited(cx));
        let on_bench = cx.subscribe_in(&bench, window, |this, _, event, window, cx| {
            if let BenchEvent::Try(field) = event {
                this.inspector.point_at(field, window, cx);
            }
            cx.notify();
        });
        let inspector = Inspector::new(&doc, root.clone(), window, cx);
        let _project = root.map(|root| {
            project::follow(root, path, cx, |this: &mut Self, project, cx| {
                this.project = project.clone();
                this.bench
                    .update(cx, |bench, cx| bench.set_project(project, cx));
                cx.notify();
            })
        });
        Self {
            doc,
            bench,
            chart,
            viewport,
            inspector,
            project: Arc::default(),
            view: VIEWS[0].0,
            active: true,
            loads: 0,
            width: Width::default(),
            confirm: ConfirmHost::new(cx),
            focus: cx.focus_handle(),
            _project,
            _changes: [on_edit, on_bench],
        }
    }

    /// The file was read or changed: everything that is made from it follows.
    fn edited(&mut self, cx: &mut Context<Self>) {
        let doc = self.doc.read(cx);
        if doc.is_open() {
            let (text, stage) = (doc.value().save(), stage(doc.value()));
            let gone = self.chart.read(cx).surface.clone();
            let gone = gone.filter(|name| !doc.value().surfaces.contains_key(name));
            let loads = doc.loads();
            let read = std::mem::replace(&mut self.loads, loads) != loads;
            self.bench.update(cx, |bench, cx| match read {
                true => bench.opened(text, cx),
                false => bench.edited(text, cx),
            });
            self.viewport.update(cx, |view, cx| view.show(stage, cx));
            if gone.is_some() {
                self.select_surface(None, cx);
            }
        }
        cx.notify();
    }

    /// Draws `surface` on the chart and drives the test on it.
    pub(crate) fn select_surface(&mut self, surface: Option<String>, cx: &mut Context<Self>) {
        self.bench.update(cx, |bench, cx| {
            bench.set_surface(surface.as_deref().unwrap_or("default"), cx);
        });
        self.chart.update(cx, |chart, cx| {
            chart.surface = surface;
            cx.notify();
        });
        cx.notify();
    }

    pub(crate) fn show_view(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        if let View::Grip(way) = view {
            self.chart.update(cx, |chart, cx| {
                chart.way = way;
                cx.notify();
            });
        }
        self.follow_view(cx);
        cx.notify();
    }

    fn follow_view(&mut self, cx: &mut Context<Self>) {
        let shown = self.active && self.view == View::Size;
        self.viewport
            .update(cx, |viewport, cx| viewport.set_visible(shown, cx));
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let views = VIEWS.into_iter().enumerate().map(|(i, (view, label))| {
            Button::new(("view", i))
                .debug_selector(move || format!("view-{i}"))
                .label(t!(label).to_string())
                .selected(self.view == view)
        });
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_2()
            .child(chrome::file_buttons(&self.doc, &self.confirm, cx))
            .child(
                ButtonGroup::new("views")
                    .outline()
                    .small()
                    .children(views)
                    .on_click(cx.listener(|this, chosen: &Vec<usize>, _, cx| {
                        if let Some((view, _)) = chosen.first().and_then(|i| VIEWS.get(*i)) {
                            this.show_view(*view, cx);
                        }
                    })),
            )
            .child(div().flex_1())
            .child(self.car_menu(cx))
    }

    /// The vehicle the wheel is tested on.
    fn car_menu(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let bench = self.bench.read(cx);
        let name = bench.car_name().unwrap_or_default();
        let label = if name.is_empty() {
            t!("Vehicles.Bench.Car").to_string()
        } else {
            t!("Vehicles.Bench.TestedIn", name = name).to_string()
        };
        let (project, chosen, bench) = (
            self.project.clone(),
            bench.car().clone(),
            self.bench.clone(),
        );
        Button::new("test-car")
            .ghost()
            .small()
            .label(label)
            .tooltip(t!("Vehicles.Bench.CarTip").to_string())
            .popup_menu(move |mut menu, _, _| {
                let files = project.vehicles.iter().map(|path| {
                    let name = path.rsplit('/').next().unwrap_or(path);
                    (name.to_owned(), TestCar::File(path.clone()))
                });
                let any = (t!("Vehicles.Bench.AnyCar").to_string(), TestCar::Any);
                let shipped = (t!("Vehicles.Bench.Example").to_string(), TestCar::Example);
                for (name, car) in std::iter::once(any).chain(files).chain([shipped]) {
                    let bench = bench.clone();
                    let item = PopupMenuItem::new(name).checked(chosen == car);
                    menu = menu.item(item.on_click(move |_, _, cx| {
                        let car = car.clone();
                        bench.update(cx, |bench, cx| bench.set_car(car, cx));
                    }));
                }
                menu.scrollable()
            })
    }

    fn centre(&self, cx: &App) -> gpui::AnyElement {
        if self.view != View::Size {
            return self.chart.clone().into_any_element();
        }
        let file = self.doc.read(cx).value();
        let (across, wide) = (file.radius * 2.0, file.width * 1000.0);
        let size = t!(
            "Vehicles.Wheel.SizeShown",
            across = format!("{across:.2}"),
            wide = format!("{wide:.0}")
        );
        let none = file.mesh.as_ref().is_none_or(|mesh| mesh.is_empty());
        let stand_in = none.then(|| t!("Vehicles.Wheel.StandIn").to_string());
        let theme = cx.theme();
        div()
            .relative()
            .size_full()
            .child(self.viewport.clone())
            .child(
                v_flex()
                    .absolute()
                    .left_2()
                    .top_2()
                    .px_2()
                    .py_1()
                    .rounded(theme.radius)
                    .text_xs()
                    .bg(theme.background.opacity(0.8))
                    .child(size.to_string())
                    .children(stand_in),
            )
            .into_any_element()
    }
}

impl EventEmitter<PanelEvent> for WheelEditor {}

impl Focusable for WheelEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let asked = self.confirm.focus_handle(cx);
        asked.unwrap_or_else(|| self.focus.clone())
    }
}

impl Panel for WheelEditor {
    fn panel_name(&self) -> &'static str {
        EDITOR
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.doc.read(cx).file_name().into())
    }

    fn tab_icon(&self, _: &App) -> Option<IconName> {
        Some(crate::provider::WHEEL_ICON)
    }

    fn tab_unsaved(&self, cx: &App) -> bool {
        self.doc.read(cx).is_dirty()
    }

    fn panel_file_path(&self, cx: &App) -> Option<PathBuf> {
        Some(self.doc.read(cx).path().to_owned())
    }

    fn title(&self, _: &Window, cx: &App) -> gpui::AnyElement {
        SharedString::from(self.doc.read(cx).file_name()).into_any_element()
    }

    fn set_active(&mut self, active: bool, _: &mut Window, cx: &mut App) {
        self.active = active;
        let shown = active && self.view == View::Size;
        self.viewport
            .update(cx, |viewport, cx| viewport.set_visible(shown, cx));
    }
}

impl Render for WheelEditor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shell = Shell {
            toolbar: self.toolbar(cx).into_any_element(),
            banners: chrome::banners(&self.doc, cx),
            centre: self.centre(cx),
            bench: self.bench.clone().into_any_element(),
            inspector: self.inspector_element(window, cx),
            status: chrome::status_bar(&self.doc, cx).into_any_element(),
        };
        let (background, foreground) = (cx.theme().background, cx.theme().foreground);
        let content = shell
            .element(&self.width, cx.entity_id(), cx)
            .relative()
            .key_context("VehicleWheelEditor")
            .track_focus(&self.focus)
            .bg(background)
            .text_color(foreground)
            .on_action(cx.listener(|this, _: &Undo, _, cx| this.doc.update(cx, Document::undo)))
            .on_action(cx.listener(|this, _: &Redo, _, cx| this.doc.update(cx, Document::redo)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                if event.keystroke.modifiers.secondary() && event.keystroke.key == "s" {
                    this.doc.update(cx, Document::save);
                    cx.stop_propagation();
                }
            }));
        self.confirm.wrap(content)
    }
}

#[cfg(test)]
mod tests {
    use super::{Look, stage};
    use vehicles_assets::{Reference, WheelFile};

    #[::core::prelude::v1::test]
    fn a_wheel_without_a_mesh_is_a_cylinder_of_its_size() {
        let mut file = WheelFile::default();
        let plain = stage(&file);
        assert_eq!(plain.props[0].look, Look::Cylinder);
        assert!((plain.props[0].scale.x - 0.62).abs() < 1.0e-5);
        // The guides touch the ground and end where the tire does.
        let ends = || plain.guides.iter().flatten();
        let low = ends().map(|p| p.y).fold(f32::MAX, f32::min);
        let side = ends().map(|p| p.x).fold(f32::MIN, f32::max);
        assert!(low.abs() < 1.0e-5 && (side - 0.1025).abs() < 1.0e-5);

        file.mesh = Some(Reference::new("", "wheel.mesh"));
        let meshed = stage(&file);
        assert!(matches!(meshed.props[0].look, Look::Mesh(_)));
        assert_eq!(meshed.guides, plain.guides);
    }
}
