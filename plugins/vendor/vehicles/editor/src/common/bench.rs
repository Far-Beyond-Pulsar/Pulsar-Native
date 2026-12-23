//! The strip under every vehicle editor: a test, how it went before the
//! change and how it goes now, and a picture of both.
//!
//! It follows the editor's document ([`Bench::follow`]).
//! The runs are made in one editor task at a time, for what was asked last: an
//! edit during a run is run next, and the results of anything older never
//! replace a newer one's. When nothing waits, the other four tests are run
//! once, so a test the change broke is marked without being opened.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use editor_task_queue::{TaskDescription, TaskDuration};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    Context, Entity, EventEmitter, InteractiveElement as _, IntoElement, ParentElement as _,
    Render, SharedString, Styled as _, Task, Window, div, px,
};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::{ActiveTheme as _, Disableable as _, Selectable as _, Sizable as _, h_flex, v_flex};
use ui_common::in_task::InTask as _;
use vehicles_assets::{Document as _, Overrides, Reference, VehicleFile, resolve};
use vehicles_sim::VehicleSpec;
use vehicles_sim::bench::{Run, Test, run};

use super::document::{Asset, Document};
use super::project::{EXAMPLE, Edited, Example, Project};
use super::{picture, words};

/// What the edited file is to the vehicle it is tested in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Vehicle,
    Engine,
    Wheel,
}

/// The vehicle a part is tested in.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum TestCar {
    /// The project's first vehicle with the part; without one, its first
    /// vehicle; without any, [`TestCar::Example`].
    #[default]
    Any,
    /// Project-relative.
    File(String),
    Example,
}

/// What stays the same between "before" and "now".
#[derive(Clone)]
struct Setup {
    project: Arc<Project>,
    part: Part,
    /// The edited file, project-relative.
    path: String,
    car: TestCar,
    /// What it is driven on, a surface name.
    surface: String,
}

/// A test that was driven.
#[derive(Clone)]
pub struct Drive {
    pub spec: Arc<VehicleSpec>,
    pub run: Run,
    /// The file name of the vehicle.
    pub car: String,
}

type Driven = Result<Arc<Drive>, String>;

impl Setup {
    fn car(&self) -> TestCar {
        match &self.car {
            TestCar::Any => {
                let project = &self.project;
                let first = || project.vehicles.first().map(String::as_str);
                let with = project.vehicle_with(&self.path).or_else(first);
                with.map_or(TestCar::Example, |path| TestCar::File(path.into()))
            }
            chosen => chosen.clone(),
        }
    }

    /// The vehicle to test, with `text` as the edited file.
    fn spec(&self, text: &str) -> Result<(Arc<VehicleSpec>, String), String> {
        let texts = [(self.path.clone(), text.to_owned())];
        let own = Reference::new("", self.path.clone());
        let mut overrides = Overrides::default();
        let (vehicle, shipped) = match (self.part, self.car()) {
            (Part::Vehicle, _) => (self.path.clone(), false),
            (_, TestCar::File(path)) => (path, false),
            _ => (EXAMPLE.to_owned(), true),
        };
        let files = Edited {
            files: if shipped { &Example } else { &*self.project },
            texts: &texts,
        };
        // In a vehicle without it, the part stands in for the one it names.
        if self.part != Part::Vehicle && (shipped || !self.project.names(&vehicle, &self.path)) {
            match self.part {
                Part::Engine => overrides.engine = Some(own),
                _ => overrides.wheel = Some(own),
            }
        }
        let missing = || t!("Vehicles.Bench.NoVehicle", name = vehicle).to_string();
        let file = vehicles_assets::Files::text(&files, &vehicle).ok_or_else(missing)?;
        let file = VehicleFile::load(&file).map_err(|error| error.to_string())?;
        let resolved = resolve(&file, &files, &overrides).map_err(|error| error.to_string())?;
        let name = vehicle.rsplit('/').next().unwrap_or(&vehicle);
        Ok((resolved.vehicle.spec, name.to_owned()))
    }

    fn drive(&self, (spec, car): &(Arc<VehicleSpec>, String), test: Test) -> Driven {
        let surface = spec.surfaces.index(&self.surface);
        let run = run(spec.clone(), test, surface).map_err(|error| error.to_string())?;
        Ok(Arc::new(Drive {
            spec: spec.clone(),
            run,
            car: car.clone(),
        }))
    }
}

/// What the bench shows: one test, driven as before and as now.
#[derive(Clone)]
pub struct Shown {
    pub test: Test,
    pub before: Driven,
    pub now: Driven,
}

/// A value of the file that can change the result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Try {
    /// A locale key.
    pub label: &'static str,
    /// The field, as `vehicles_assets` names it in findings.
    pub field: &'static str,
}

pub enum BenchEvent {
    /// New results are shown.
    Driven,
    /// The author wants to change this field.
    Try(&'static str),
}

pub struct Bench {
    setup: Setup,
    /// The file as it was and as it is; `None` until it is read.
    before: Option<String>,
    now: Option<String>,
    test: Test,
    shown: Option<Shown>,
    /// By [`Test::ALL`]: the vehicle as it is now does something no one wants.
    warned: [bool; 5],
    /// Which values change a result, best first.
    tries: fn(&Drive) -> &'static [Try],
    /// The runs being made, and what stops them.
    running: Option<(Task<()>, Arc<AtomicBool>)>,
    /// Something was asked for that is not being run.
    waiting: bool,
    /// The run of "before" that is shown is not of what is asked for now.
    before_is_old: bool,
    /// Which reading of the file "before" is.
    loads: usize,
}

impl EventEmitter<BenchEvent> for Bench {}

impl Bench {
    pub fn new(part: Part, path: String, tries: fn(&Drive) -> &'static [Try]) -> Self {
        Self {
            setup: Setup {
                project: Arc::default(),
                part,
                path,
                car: TestCar::Any,
                surface: "default".into(),
            },
            before: None,
            now: None,
            test: match part {
                Part::Engine => Test::Launch,
                _ => Test::Corner,
            },
            shown: None,
            warned: [false; 5],
            tries,
            running: None,
            waiting: false,
            before_is_old: true,
            loads: 0,
        }
    }

    pub fn shown(&self) -> Option<&Shown> {
        self.shown.as_ref()
    }

    pub fn test(&self) -> Test {
        self.test
    }

    pub fn car(&self) -> &TestCar {
        &self.setup.car
    }

    /// The vehicle in the results shown.
    pub fn car_name(&self) -> Option<String> {
        let shown = self.shown.as_ref()?;
        shown.now.as_ref().ok().map(|drive| drive.car.clone())
    }

    /// Follows the file: what was read from disk is "before", an edit "now".
    pub fn follow<A: Asset>(&mut self, doc: &Entity<Document<A>>, cx: &mut Context<Self>) {
        let doc = doc.read(cx);
        if !doc.is_open() {
            return;
        }
        let (text, loads) = (doc.value().save(), doc.loads());
        if std::mem::replace(&mut self.loads, loads) == loads {
            self.edited(text, cx);
        } else {
            self.opened(text, cx);
        }
    }

    pub fn project(&self) -> &Arc<Project> {
        &self.setup.project
    }

    /// The file was read from disk: what "before" means until told otherwise.
    pub fn opened(&mut self, text: String, cx: &mut Context<Self>) {
        self.before = Some(text.clone());
        self.now = Some(text);
        self.drive(cx);
    }

    /// The file is `text` now.
    pub fn edited(&mut self, text: String, cx: &mut Context<Self>) {
        if self.now.as_ref() != Some(&text) {
            self.now = Some(text);
            self.drive_now(cx);
        }
    }

    pub fn set_project(&mut self, project: Arc<Project>, cx: &mut Context<Self>) {
        self.setup.project = project;
        self.drive(cx);
    }

    pub fn set_car(&mut self, car: TestCar, cx: &mut Context<Self>) {
        if self.setup.car != car {
            self.setup.car = car;
            self.drive(cx);
        }
    }

    pub fn set_surface(&mut self, surface: &str, cx: &mut Context<Self>) {
        if self.setup.surface != surface {
            self.setup.surface = surface.into();
            self.drive(cx);
        }
    }

    pub fn choose(&mut self, test: Test, cx: &mut Context<Self>) {
        if self.test != test {
            self.test = test;
            self.drive(cx);
        }
    }

    /// Later changes are compared with the file as it is now.
    pub fn set_before(&mut self, cx: &mut Context<Self>) {
        self.before = self.now.clone();
        self.drive(cx);
    }

    pub fn is_changed(&self) -> bool {
        self.before != self.now
    }

    /// Whether every result shown is of the file as it is.
    pub fn is_settled(&self) -> bool {
        self.running.is_none() && !self.waiting
    }

    /// Runs both sides again.
    fn drive(&mut self, cx: &mut Context<Self>) {
        self.before_is_old = true;
        self.drive_now(cx);
    }

    fn drive_now(&mut self, cx: &mut Context<Self>) {
        self.waiting = true;
        match &self.running {
            Some((_, stop)) => stop.store(true, Ordering::Relaxed),
            None => self.start(cx),
        }
        cx.notify();
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.waiting = false;
        let (Some(before), Some(now)) = (self.before.clone(), self.now.clone()) else {
            return;
        };
        let (setup, test) = (self.setup.clone(), self.test);
        let shown = self.shown.as_ref().filter(|_| !self.before_is_old);
        let had = shown.map(|shown| shown.before.clone());
        self.before_is_old = false;
        let work = move || {
            let spec = setup.spec(&now);
            let drive = |spec: &Result<_, String>| match spec {
                Ok(spec) => setup.drive(spec, test),
                Err(error) => Err(error.clone()),
            };
            let driven = drive(&spec);
            let before = match had {
                Some(had) => had,
                None if before == now => driven.clone(),
                None => drive(&setup.spec(&before)),
            };
            Shown {
                test,
                before,
                now: driven,
            }
        };
        let stop = Arc::new(AtomicBool::new(false));
        let task = cx.in_task(task_description(), move |_| work(), Self::finished);
        self.running = Some((task, stop));
    }

    fn finished(&mut self, shown: Shown, cx: &mut Context<Self>) {
        self.running = None;
        // A test left meanwhile is not shown under the new one's name.
        if shown.test == self.test {
            self.mark(shown.test, &shown.now);
            self.shown = Some(shown);
            cx.emit(BenchEvent::Driven);
        }
        if self.waiting {
            self.start(cx);
        } else {
            self.drive_others(cx);
        }
        cx.notify();
    }

    fn mark(&mut self, test: Test, driven: &Driven) {
        let bad = driven.as_ref().is_ok_and(|d| words::is_bad(&d.run.outcome));
        if let Some(place) = Test::ALL.iter().position(|t| *t == test) {
            self.warned[place] = bad;
        }
    }

    fn drive_others(&mut self, cx: &mut Context<Self>) {
        let Some(now) = self.now.clone() else { return };
        let (setup, done) = (self.setup.clone(), self.test);
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let task = cx.in_task(
            task_description(),
            move |_| {
                let mut results = Vec::new();
                let Ok(spec) = setup.spec(&now) else {
                    return results;
                };
                for test in Test::ALL.into_iter().filter(|test| *test != done) {
                    if stopped.load(Ordering::Relaxed) {
                        break;
                    }
                    results.push((test, setup.drive(&spec, test)));
                }
                results
            },
            |this, results, cx| {
                this.running = None;
                if this.waiting {
                    this.start(cx);
                } else {
                    for (test, driven) in results {
                        this.mark(test, &driven);
                    }
                }
                cx.notify();
            },
        );
        self.running = Some((task, stop));
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, warning) = (theme.muted_foreground, theme.warning);
        let tests = Test::ALL.into_iter().enumerate().map(|(i, test)| {
            let name = SharedString::from(words::name(test));
            Button::new(("test", i))
                .debug_selector(move || format!("test-{i}"))
                .ghost()
                .small()
                .selected(self.test == test)
                .label(name)
                .when(self.warned[i], |button| {
                    button.child(div().size(px(6.0)).rounded_full().bg(warning))
                })
                .on_click(cx.listener(move |this, _, _, cx| this.choose(test, cx)))
        });
        h_flex()
            .w_full()
            .flex_wrap()
            .gap_1()
            .px_2()
            .py_1()
            .children(tests)
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(muted)
                    .child(words::course(self.test)),
            )
            .child(div().flex_1())
            .child(
                Button::new("set-before")
                    .debug_selector(|| "set-before".into())
                    .outline()
                    .xsmall()
                    .label(t!("Vehicles.Bench.SetBefore").to_string())
                    .tooltip(t!("Vehicles.Bench.SetBeforeTip").to_string())
                    .disabled(!self.is_changed())
                    .on_click(cx.listener(|this, _, _, cx| this.set_before(cx))),
            )
    }

    fn sentences(&self, shown: &Shown, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let theme = cx.theme();
        let (muted, danger) = (theme.muted_foreground, theme.danger);
        let line = |label: String, text: gpui::AnyElement| {
            h_flex()
                .items_start()
                .gap_2()
                .child(
                    div()
                        .w(px(52.0))
                        .flex_none()
                        .text_xs()
                        .text_color(muted)
                        .child(label),
                )
                .child(div().flex_1().min_w_0().child(text))
        };
        let said = |driven: &Driven, old: bool| match driven {
            Ok(drive) => {
                let text = words::sentence(drive).element();
                div()
                    .when(old, |d| d.text_color(muted))
                    .child(text)
                    .into_any_element()
            }
            Err(why) => div()
                .text_color(danger)
                .child(t!("Vehicles.Bench.CannotDrive", why = why).to_string())
                .into_any_element(),
        };
        let changed = self.is_changed();
        let tries = shown
            .now
            .as_ref()
            .map_or(&[][..], |drive| (self.tries)(drive));
        let buttons = tries.iter().map(|one| {
            Button::new(one.field)
                .debug_selector(|| format!("try-{}", one.field))
                .outline()
                .xsmall()
                .label(t!(one.label).to_string())
                .on_click(cx.listener(|_, _, _, cx| cx.emit(BenchEvent::Try(one.field))))
        });
        v_flex()
            .flex_1()
            .min_w(px(220.0))
            .gap_1()
            .text_sm()
            .when(changed, |d| {
                let text = said(&shown.before, true);
                d.child(line(t!("Vehicles.Bench.Before").to_string(), text))
            })
            .child(line(
                t!("Vehicles.Bench.Now").to_string(),
                said(&shown.now, false),
            ))
            .when(!tries.is_empty(), |d| {
                let row = h_flex().flex_wrap().gap_1().children(buttons);
                d.child(line(
                    t!("Vehicles.Bench.Try").to_string(),
                    row.into_any_element(),
                ))
            })
            .when(!changed, |d| {
                d.child(line(
                    String::new(),
                    div()
                        .text_xs()
                        .text_color(muted)
                        .child(t!("Vehicles.Bench.Hint").to_string())
                        .into_any_element(),
                ))
            })
    }
}

fn task_description() -> TaskDescription {
    TaskDescription::new(
        t!("Vehicles.Task.Drive").to_string(),
        "vehicles.editor",
        TaskDuration::Short,
    )
}

impl Render for Bench {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let border = cx.theme().border;
        // The last test's result is not shown under another test's name.
        let shown = self.shown.clone().filter(|s| s.test == self.test);
        let body = shown.map(|shown| {
            h_flex()
                .w_full()
                .flex_wrap()
                .items_start()
                .gap_3()
                .px_3()
                .pb_2()
                .child(self.sentences(&shown, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w(px(220.0))
                        .h(px(132.0))
                        .child(picture::element(&shown, self.is_changed(), cx)),
                )
        });
        v_flex()
            .w_full()
            .min_h(px(180.0))
            .border_t_1()
            .border_color(border)
            .child(self.header(cx))
            .children(body)
    }
}
