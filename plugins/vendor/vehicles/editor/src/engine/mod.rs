//! The Engine editor (`.vengine`): torque over engine speed, what each gear
//! pulls, and what a change does to the car the engine is in.

mod chart;
mod inspector;
mod points;

use std::path::PathBuf;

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
use ui::{
    ActiveTheme as _, Disableable as _, IconName, Selectable as _, Sizable as _, h_flex, v_flex,
};
use vehicles_assets::EngineFile;
use vehicles_sim::bench::Outcome;

use crate::common::bench::{Bench, BenchEvent, Drive, Part, Try};
use crate::common::chrome;
use crate::common::document::{Asset as _, Document};
use crate::common::project::{self, Project};
use crate::common::shell::{Shell, Width};

#[cfg(test)]
pub(crate) use chart::Handle;
pub(crate) use chart::{EngineChart, View};
use inspector::Inspector;
use points::{PointsCard, PointsEvent};

/// The editor's id: tabs are restored by it.
pub const EDITOR: &str = "vehicle-engine-editor";

const VIEWS: [(View, &str); 2] = [
    (View::Torque, "Vehicles.Engine.ViewTorque"),
    (View::Pull, "Vehicles.Engine.ViewPull"),
];

/// The engine's own values that move a result.
fn tries(drive: &Drive) -> &'static [Try] {
    const FIRST: Try = Try {
        label: "Vehicles.Engine.FirstGear",
        field: "gearbox.ratios[0]",
    };
    const SHIFT: Try = Try {
        label: "Vehicles.Engine.ShiftTime",
        field: "gearbox.shift_time",
    };
    match drive.run.outcome {
        Outcome::Launch { .. } => &[FIRST, SHIFT],
        Outcome::Hill { .. } => &[FIRST],
        Outcome::Corner { .. } | Outcome::Jump { .. } | Outcome::Brake { .. } => &[],
    }
}

pub struct EngineEditor {
    pub(crate) doc: Entity<Document<EngineFile>>,
    pub(crate) bench: Entity<Bench>,
    pub(crate) chart: Entity<EngineChart>,
    inspector: Inspector,
    pub(crate) points: Option<(Entity<PointsCard>, Subscription)>,
    width: Width,
    confirm: ConfirmHost,
    focus: FocusHandle,
    _project: Option<Task<()>>,
    _changes: [Subscription; 2],
}

impl EngineEditor {
    pub fn new(
        path: PathBuf,
        root: Option<PathBuf>,
        undo: Option<&UndoService>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let relative = Project::relative(root.as_deref(), &path);
        let doc = cx.new(|cx| Document::open(path.clone(), undo, cx));
        let bench = cx.new(|_| Bench::new(Part::Engine, relative, tries));
        let chart = cx.new(|cx| EngineChart::new(doc.clone(), bench.clone(), cx));
        let on_edit = cx.observe(&doc, |this, doc, cx| {
            this.bench.update(cx, |bench, cx| bench.follow(&doc, cx));
            cx.notify();
        });
        let on_bench = cx.subscribe_in(&bench, window, |this, _, event, window, cx| {
            if let BenchEvent::Try(field) = event {
                this.inspector.point_at(field, window, cx);
            }
            cx.notify();
        });
        let inspector = Inspector::new(&doc, root.clone(), window, cx);
        let _project = root.map(|root| {
            project::follow(root, path, cx, |this: &mut Self, project, cx| {
                this.bench
                    .update(cx, |bench, cx| bench.set_project(project, cx));
                cx.notify();
            })
        });
        Self {
            doc,
            bench,
            chart,
            inspector,
            points: None,
            width: Width::default(),
            confirm: ConfirmHost::new(cx),
            focus: cx.focus_handle(),
            _project,
            _changes: [on_edit, on_bench],
        }
    }

    pub(crate) fn show_view(&mut self, view: View, cx: &mut Context<Self>) {
        self.chart.update(cx, |chart, cx| {
            chart.view = view;
            cx.notify();
        });
        cx.notify();
    }

    fn ask_points(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let points = self.doc.read(cx).value().torque.clone();
        let card = cx.new(|cx| PointsCard::new(&points, window, cx));
        let done = cx.subscribe_in(&card, window, |this, _, event, window, cx| {
            if let PointsEvent::Replaced(points) = event {
                this.doc.update(cx, |doc, cx| {
                    doc.edit("Vehicles.Engine.EditTorque", "", cx, |file| {
                        file.torque.clone_from(points);
                    });
                });
            }
            this.points = None;
            window.focus(&this.focus, cx);
            cx.notify();
        });
        self.points = Some((card, done));
        cx.notify();
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (shown, open) = (self.chart.read(cx).view, self.doc.read(cx).is_open());
        let views = VIEWS.into_iter().enumerate().map(|(i, (view, label))| {
            Button::new(("view", i))
                .debug_selector(move || format!("view-{i}"))
                .label(t!(label).to_string())
                .selected(shown == view)
        });
        let paste = (shown == View::Torque).then(|| {
            Button::new("paste-points")
                .debug_selector(|| "paste-points".into())
                .outline()
                .small()
                .label(t!("Vehicles.Points.Paste").to_string())
                .disabled(!open)
                .on_click(cx.listener(|this, _, window, cx| this.ask_points(window, cx)))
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
            .children(paste)
            .child(div().flex_1())
            .child(chrome::car_menu(&self.bench, cx))
    }

    fn centre(&self, cx: &App) -> gpui::AnyElement {
        let doc = self.doc.read(cx);
        let findings = if doc.is_open() {
            doc.value().findings()
        } else {
            Vec::new()
        };
        let card = self.points.as_ref();
        let card = card.map(|(card, _)| points::over(card, cx));
        v_flex()
            .relative()
            .size_full()
            .children(chrome::findings_in(&findings, "torque", cx))
            .child(div().flex_1().min_h_0().child(self.chart.clone()))
            .children(card)
            .into_any_element()
    }
}

impl EventEmitter<PanelEvent> for EngineEditor {}

impl Focusable for EngineEditor {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        let asked = self.confirm.focus_handle(cx);
        asked.unwrap_or_else(|| self.focus.clone())
    }
}

impl Panel for EngineEditor {
    fn panel_name(&self) -> &'static str {
        EDITOR
    }

    fn tab_name(&self, cx: &App) -> Option<SharedString> {
        Some(self.doc.read(cx).file_name().into())
    }

    fn tab_icon(&self, _: &App) -> Option<IconName> {
        Some(crate::provider::ENGINE_ICON)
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
}

impl Render for EngineEditor {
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
            .key_context("VehicleEngineEditor")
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
