//! The engine's two charts: torque and power over engine speed, and what each
//! gear pulls at the wheels over road speed. Points, shift speeds and the ends
//! of the gears can be dragged.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, Entity, Hsla, IntoElement, Pixels, Point, Render, Subscription, Window,
    fill, point, px,
};
use rust_i18n::t;
use ui::ActiveTheme as _;
use vehicles_assets::EngineFile;
use vehicles_assets::engine::ShiftMode;
use vehicles_sim::aero::AIR_DENSITY;
use vehicles_sim::bench::{Test, Track};
use vehicles_sim::engine::{from_rpm, to_rpm};
use vehicles_sim::spec::{Curve, DriveSpec, EngineSpec, GearboxSpec, VehicleSpec};
use vehicles_sim::{gearbox, state::Step};

use crate::common::bench::Bench;
use crate::common::chart::{Align, Axis, Plot, dashed, dot, line, text};
use crate::common::document::Document;
use crate::common::drag::{self, DragChart};

/// Points of the torque curve stay this far apart when dragged, rpm.
const APART: f64 = 50.0;
/// A gear is drawn up to this share of the red line: past it the limiter
/// takes the fuel away.
const GEAR_END: f32 = 0.98;
/// Neighbouring gears stay this far apart when dragged.
const GEARS_APART: f64 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum View {
    Torque,
    Pull,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handle {
    Point(usize),
    /// Where an automatic box shifts up with a barely open throttle.
    Gentle,
    /// The same at full throttle.
    Full,
    /// The end of a forward gear, first gear 0.
    Gear(usize),
}

/// The engine and gearbox of `file` in a drive line like `like`.
pub(crate) fn drive_of(file: &EngineFile, like: &DriveSpec) -> DriveSpec {
    let mut file = file.clone();
    file.repair();
    let running = if file.is_electric() { 0.0 } else { 1.0 };
    let gears = &file.gearbox;
    let points = file.torque.iter();
    let points = points.map(|[rpm, torque]| [from_rpm(*rpm as f32), *torque as f32]);
    DriveSpec {
        engine: EngineSpec {
            torque: Curve(points.collect()),
            inertia: file.inertia as f32,
            idle: from_rpm(file.idle as f32) * running,
            limit: from_rpm(file.red_line as f32),
            stall: from_rpm(file.stall as f32) * running,
            // At full throttle it brakes nothing.
            drag: like.engine.drag.clone(),
        },
        gearbox: GearboxSpec {
            forward: gears.ratios.iter().map(|ratio| *ratio as f32).collect(),
            efficiency: gears.efficiency as f32,
            ..like.gearbox.clone()
        },
        ..like.clone()
    }
}

/// What a gear works against in the vehicle the engine is tested in.
#[derive(Clone, Debug)]
pub(crate) struct Car {
    drive: DriveSpec,
    /// Of a driven wheel.
    radius: f32,
    mass: f32,
    drag_area: f32,
    rolling: f32,
}

impl Car {
    pub fn of(spec: &VehicleSpec) -> Option<Self> {
        let mut wheels = spec.wheels.iter();
        let driven = wheels.find(|wheel| spec.axles[wheel.axle].drive_share > 0.0)?;
        Some(Self {
            drive: spec.drive.clone()?,
            radius: driven.radius,
            mass: spec.body.mass,
            drag_area: spec.aero.drag_area,
            rolling: driven.tire.rolling_resistance,
        })
    }

    /// Newtons at the wheels in `gear` (first gear 0) at `speed` m/s, full
    /// throttle: the simulation's own reckoning.
    fn pull(&self, drive: &DriveSpec, gear: usize, speed: f32) -> f32 {
        let gear = i8::try_from(gear + 1).unwrap_or(i8::MAX);
        self.mass * gearbox::pull(drive, gear, speed, 1.0, self.radius, self.mass, 0.0)
    }

    /// Newtons that hold it back at `speed` on a climb of `slope` radians.
    fn against(&self, speed: f32, slope: f32) -> f32 {
        let weight = self.mass * Step::default().gravity.length();
        let air = 0.5 * AIR_DENSITY * self.drag_area * speed * speed;
        air + weight * (self.rolling * slope.cos() + slope.sin())
    }

    /// m/s in `gear` with the engine at `turning` rad/s.
    fn speed(&self, drive: &DriveSpec, gear: usize, turning: f32) -> f32 {
        let gear = i8::try_from(gear + 1).unwrap_or(i8::MAX);
        turning / gearbox::ratio(&drive.gearbox, gear).max(1.0e-3) * self.radius
    }

    /// The fastest any gear can hold on the flat, m/s.
    pub fn top_speed(&self, drive: &DriveSpec) -> Option<f32> {
        const STEPS: usize = 400;
        let gears = 0..drive.gearbox.forward.len();
        let speeds = gears.flat_map(|gear| {
            let end = self.speed(drive, gear, drive.engine.limit);
            (1..=STEPS).map(move |i| (gear, end * i as f32 / STEPS as f32))
        });
        let held = speeds
            .filter(|(gear, speed)| self.pull(drive, *gear, *speed) >= self.against(*speed, 0.0));
        held.map(|(_, speed)| speed).reduce(f32::max)
    }
}

/// The slope of the Hill test, radians.
fn hill() -> f32 {
    match Test::Hill.course().track {
        Track::Slope { slope, .. } => slope,
        _ => 0.0,
    }
}

/// kW at `rpm`.
fn power(engine: &EngineSpec, rpm: f32) -> f32 {
    engine.torque.at(from_rpm(rpm)) * from_rpm(rpm) / 1000.0
}

/// The highest of `value` from one speed to another, rpm, and where.
fn peak(value: impl Fn(f32) -> f32, from: f32, to: f32) -> (f32, f32) {
    let at = (0..=200).map(|i| from + (to - from) * i as f32 / 200.0);
    let all = at.map(|rpm| (value(rpm), rpm));
    // The first of equals: where it gets there.
    all.fold(
        (0.0, from),
        |best, next| if next.0 > best.0 { next } else { best },
    )
}

/// An axis with as many marks as `beside`, up to `high` or more.
fn matching(beside: Axis, high: f32) -> Axis {
    let marks = ((beside.to - beside.from) / beside.step).round().max(1.0);
    let least = (high / marks).max(1.0e-3);
    let size = 10.0f32.powf(least.log10().floor());
    let steps = [1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0].map(|s| s * size);
    let step = steps.into_iter().find(|s| *s >= least).unwrap_or(steps[9]);
    Axis::new(0.0, step * marks, step)
}

struct Drag {
    handle: Handle,
    /// Kept while dragging, so the chart holds still under the pointer.
    axes: (Axis, Axis),
}

pub struct EngineChart {
    doc: Entity<Document<EngineFile>>,
    bench: Entity<Bench>,
    pub(crate) view: View,
    drag: Option<Drag>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _drawn_again: [Subscription; 2],
}

impl EngineChart {
    pub fn new(
        doc: Entity<Document<EngineFile>>,
        bench: Entity<Bench>,
        cx: &mut Context<Self>,
    ) -> Self {
        let on_edit = cx.observe(&doc, |_, _, cx| cx.notify());
        let on_run = cx.observe(&bench, |_, _, cx| cx.notify());
        Self {
            doc,
            bench,
            view: View::Torque,
            drag: None,
            bounds: Rc::default(),
            _drawn_again: [on_edit, on_run],
        }
    }

    /// The vehicle in the results shown.
    fn car(&self, cx: &App) -> Option<Car> {
        let shown = self.bench.read(cx).shown()?;
        Car::of(&shown.now.as_ref().ok()?.spec)
    }

    fn axes(&self, file: &EngineFile, car: Option<&Car>) -> (Axis, Axis) {
        let red_line = file.red_line as f32;
        match (self.view, car) {
            (View::Pull, Some(car)) => {
                let drive = drive_of(file, &car.drive);
                let gears = 0..drive.gearbox.forward.len();
                let end = |gear| car.speed(&drive, gear, drive.engine.limit);
                let fastest = gears.map(end).fold(1.0, f32::max);
                let steepest = car.against(0.0, hill());
                let turning = to_rpm(drive.engine.limit);
                let first = |rpm: f32| car.pull(&drive, 0, car.speed(&drive, 0, from_rpm(rpm)));
                let (most, _) = peak(first, 0.0, turning);
                let most = most.max(steepest) / 1000.0;
                (
                    Axis::around(0.0, fastest * 3.6 * 1.05),
                    Axis::around(0.0, most * 1.1),
                )
            }
            _ => {
                let most = file.torque.iter().map(|p| p[1] as f32).fold(1.0, f32::max);
                (
                    Axis::around(0.0, red_line * 1.15),
                    Axis::around(0.0, most * 1.15),
                )
            }
        }
    }

    fn plot(&self, file: &EngineFile, car: Option<&Car>) -> Plot {
        let held = self.drag.as_ref().map(|drag| drag.axes);
        let (x, y) = held.unwrap_or_else(|| self.axes(file, car));
        Plot::new(self.bounds.get(), [48.0, 30.0, 44.0, 38.0], x, y)
    }

    /// Where the draggable points are.
    pub(crate) fn handles(&self, cx: &App) -> Vec<(Handle, Point<Pixels>)> {
        let file = self.doc.read(cx).value();
        let car = self.car(cx);
        let plot = self.plot(file, car.as_ref());
        match (self.view, car) {
            (View::Torque, _) => {
                let points = file.torque.iter().enumerate();
                let points =
                    points.map(|(i, p)| (Handle::Point(i), plot.at(p[0] as f32, p[1] as f32)));
                let shifts = [
                    (Handle::Gentle, file.gearbox.eco_rpm),
                    (Handle::Full, file.gearbox.power_rpm),
                ];
                let automatic = file.gearbox.mode == ShiftMode::Automatic;
                let shifts = shifts.into_iter().filter(|_| automatic);
                let shifts = shifts.map(|(handle, rpm)| (handle, plot.at(rpm as f32, 0.0)));
                points.chain(shifts).collect()
            }
            (View::Pull, Some(car)) => {
                let drive = drive_of(file, &car.drive);
                let gears = 0..drive.gearbox.forward.len();
                gears
                    .map(|gear| {
                        let speed = car.speed(&drive, gear, drive.engine.limit * GEAR_END);
                        let pull = car.pull(&drive, gear, speed) / 1000.0;
                        (Handle::Gear(gear), plot.at(speed * 3.6, pull))
                    })
                    .collect()
            }
            (View::Pull, None) => Vec::new(),
        }
    }

    fn paint_torque(&self, file: &EngineFile, window: &mut Window, cx: &mut App) {
        let theme = cx.theme();
        let (torque_color, power_color) = (theme.info, theme.warning);
        let (full, gentle, danger) = (theme.success, theme.muted_foreground, theme.danger);
        let (foreground, back) = (theme.foreground, theme.background);
        let mut read = file.clone();
        read.repair();
        let points = read.torque.iter();
        let points = points.map(|[rpm, torque]| [from_rpm(*rpm as f32), *torque as f32]);
        let engine = EngineSpec {
            torque: Curve(points.collect()),
            drag: Curve::default(),
            inertia: 1.0,
            idle: 0.0,
            limit: from_rpm(read.red_line as f32),
            stall: 0.0,
        };
        let plot = self.plot(file, None);
        let (Some(first), Some(last)) = (read.torque.first(), read.torque.last()) else {
            return;
        };
        let (from, to) = (first[0] as f32, last[0] as f32);
        let red_line = (read.red_line as f32).min(plot.x.to);
        let torque = |rpm: f32| engine.torque.at(from_rpm(rpm));
        let end = to.min(red_line).max(from);
        let (most, most_at) = peak(torque, from, end);
        let (strongest, strongest_at) = peak(|rpm| power(&engine, rpm), from, end);
        let whole = peak(|rpm| power(&engine, rpm), from, to).0;
        let beside = matching(plot.y, whole * 1.05);

        // Past the red line there is no fuel.
        let area = plot.area;
        let red = plot.at(red_line, 0.0).x;
        let past = Bounds::from_corners(point(red, area.top()), area.bottom_right());
        window.paint_quad(fill(past, danger.opacity(0.08)));
        plot.grid(
            Some(t!("Vehicles.Engine.Speed").to_string().into()),
            window,
            cx,
        );
        let marks = (beside.to / beside.step).round() as usize;
        for i in 0..=marks {
            let value = beside.step * i as f32;
            let at = plot.at(plot.x.to, plot.y.to * value / beside.to);
            let digits = usize::from(beside.step.fract() > 0.01);
            let label = format!("{value:.digits$}");
            let at = at + point(px(6.0), px(-7.0));
            text(label, at, Align::Left, power_color, window, cx);
        }

        let mark =
            |rpm: f32, color: Hsla, name: String, down: f32, window: &mut Window, cx: &mut App| {
                let foot = plot.at(rpm, 0.0);
                let top = point(foot.x, area.top());
                dashed(&[top, foot], 1.0, color, window);
                let beside = top + point(px(4.0), px(down));
                text(name, beside, Align::Left, color, window, cx);
            };
        if file.gearbox.mode == ShiftMode::Automatic {
            let (eco, power) = (file.gearbox.eco_rpm as f32, file.gearbox.power_rpm as f32);
            let name = t!("Vehicles.Engine.GentleMark").to_string();
            mark(eco, gentle, name, 2.0, window, cx);
            let name = t!("Vehicles.Engine.FullMark").to_string();
            mark(power, full, name, 18.0, window, cx);
        }
        line(
            &[point(red, area.top()), point(red, area.bottom())],
            1.5,
            danger,
            window,
        );
        let by_line = point(red + px(4.0), area.top() + px(34.0));
        let name = t!("Vehicles.Engine.RedLineMark").to_string();
        text(name, by_line, Align::Left, danger, window, cx);

        // Straight lines between its points, as the simulation reads it.
        let curve: Vec<_> = read
            .torque
            .iter()
            .map(|p| plot.at(p[0] as f32, p[1] as f32))
            .collect();
        line(&curve, 2.5, torque_color, window);
        let powers = (0..=160).map(|i| from + (to - from) * i as f32 / 160.0);
        let powers: Vec<_> = powers
            .map(|rpm| plot.at(rpm, power(&engine, rpm) / beside.to * plot.y.to))
            .collect();
        line(&powers, 2.0, power_color, window);

        let above = area.origin - point(px(0.0), px(22.0));
        let title = t!(
            "Vehicles.Engine.TorqueTitle",
            most = format!("{most:.0}"),
            at = format!("{most_at:.0}")
        );
        text(
            title.to_string(),
            above,
            Align::Left,
            torque_color,
            window,
            cx,
        );
        let above = point(area.right(), above.y);
        let title = t!(
            "Vehicles.Engine.PowerTitle",
            most = format!("{strongest:.0}"),
            at = format!("{strongest_at:.0}")
        );
        text(
            title.to_string(),
            above,
            Align::Right,
            power_color,
            window,
            cx,
        );

        for (handle, at) in self.handles(cx) {
            let edge = match handle {
                Handle::Gentle => gentle,
                Handle::Full => full,
                _ => foreground,
            };
            dot(at, 7.0, back, Some(edge), window);
        }
    }

    fn paint_pull(&self, file: &EngineFile, window: &mut Window, cx: &mut App) {
        let theme = cx.theme();
        let (foreground, back, muted) =
            (theme.foreground, theme.background, theme.muted_foreground);
        let (flat, climb) = (theme.danger, theme.warning);
        let gears = [
            theme.chart_1,
            theme.chart_2,
            theme.chart_3,
            theme.chart_4,
            theme.chart_5,
        ];
        let Some(car) = self.car(cx) else {
            let middle = self.bounds.get().center();
            let why = t!("Vehicles.Engine.PullNeedsCar").to_string();
            return text(why, middle, Align::Centre, muted, window, cx);
        };
        let drive = drive_of(file, &car.drive);
        let plot = self.plot(file, Some(&car));
        let area = plot.area;
        plot.grid(
            Some(t!("Vehicles.Engine.RoadSpeed").to_string().into()),
            window,
            cx,
        );
        let above = area.origin - point(px(0.0), px(22.0));
        let title = t!("Vehicles.Engine.PullTitle").to_string();
        text(title, above, Align::Left, foreground, window, cx);

        let grade = format!("{:.0}", hill().tan() * 100.0);
        let against = [
            (0.0, flat, t!("Vehicles.Engine.DragFlat").to_string()),
            (
                hill(),
                climb,
                t!("Vehicles.Engine.Grade", grade = grade).to_string(),
            ),
        ];
        for (slope, color, name) in against {
            let speeds = (0..=60).map(|i| plot.x.to * i as f32 / 60.0);
            let points: Vec<_> = speeds
                .map(|kmh| (kmh, car.against(kmh / 3.6, slope) / 1000.0))
                .take_while(|(_, force)| *force <= plot.y.to)
                .map(|(kmh, force)| plot.at(kmh, force))
                .collect();
            line(&points, 2.0, color, window);
            if let Some(end) = points.last() {
                let at = *end - point(px(4.0), px(18.0));
                text(name, at, Align::Right, color, window, cx);
            }
        }

        let (idle, limit) = (drive.engine.idle, drive.engine.limit * GEAR_END);
        for (handle, end) in self.handles(cx) {
            let Handle::Gear(gear) = handle else { continue };
            let color = gears[gear % gears.len()];
            let turning = (0..=80).map(|i| idle + (limit - idle) * i as f32 / 80.0);
            let points: Vec<_> = turning
                .map(|turning| car.speed(&drive, gear, turning))
                .map(|speed| plot.at(speed * 3.6, car.pull(&drive, gear, speed) / 1000.0))
                .collect();
            line(&points, 2.2, color, window);
            dot(end, 7.0, back, Some(color), window);
            let above = end - point(px(0.0), px(24.0));
            text(
                format!("{}", gear + 1),
                above,
                Align::Centre,
                color,
                window,
                cx,
            );
        }

        if let Some(top) = car.top_speed(&drive) {
            let foot = plot.at(top * 3.6, 0.0);
            let head = point(foot.x, area.top());
            dashed(&[head, foot], 1.0, foreground, window);
            let name = t!("Vehicles.Engine.Top", speed = format!("{:.0}", top * 3.6));
            let beside = head + point(px(-5.0), px(2.0));
            text(
                name.to_string(),
                beside,
                Align::Right,
                foreground,
                window,
                cx,
            );
        }
    }
}

impl DragChart for EngineChart {
    fn bounds(&self) -> &Rc<Cell<Bounds<Pixels>>> {
        &self.bounds
    }

    fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    fn press(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let doc = self.doc.read(cx);
        if !doc.is_open() {
            return;
        }
        let axes = self.axes(doc.value(), self.car(cx).as_ref());
        if let Some(handle) = drag::nearest(self.handles(cx), at) {
            self.drag = Some(Drag { handle, axes });
            cx.notify();
        }
    }

    fn pull(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(handle) = self.drag.as_ref().map(|drag| drag.handle) else {
            return;
        };
        let car = self.car(cx);
        let file = self.doc.read(cx).value();
        let plot = self.plot(file, car.as_ref());
        let (x, y) = plot.value(at);
        let round = |value: f32, to: f64| (f64::from(value) / to).round() * to;
        let (rpm, most) = (round(x, APART), f64::from(plot.x.to));
        // The ratio with which the gear ends at this speed.
        let ratio = car.map(|car| {
            let drive = drive_of(file, &car.drive);
            let turning = drive.engine.limit * GEAR_END;
            let whole = turning / (x / 3.6).max(0.5) * car.radius;
            f64::from(whole / drive.gearbox.final_ratio.max(1.0e-3))
        });
        self.doc.update(cx, |doc, cx| match handle {
            Handle::Point(i) => {
                let field = format!("chart.torque[{i}]");
                doc.edit("Vehicles.Engine.EditTorque", field, cx, |file| {
                    let points = &mut file.torque;
                    let low = i.checked_sub(1).and_then(|i| points.get(i));
                    let low = low.map_or(0.0, |p| p[0] + APART);
                    let high = points.get(i + 1).map_or(most, |p| p[0] - APART);
                    if let Some(point) = points.get_mut(i) {
                        *point = [rpm.min(high).max(low), round(y, 1.0)];
                    }
                });
            }
            Handle::Gentle => {
                let label = "Vehicles.Engine.ShiftGentle";
                doc.edit(label, "gearbox.eco_rpm", cx, |file| {
                    file.gearbox.eco_rpm = rpm.min(file.gearbox.power_rpm).max(file.idle);
                });
            }
            Handle::Full => {
                let label = "Vehicles.Engine.ShiftFull";
                doc.edit(label, "gearbox.power_rpm", cx, |file| {
                    let lowest = file.gearbox.eco_rpm;
                    file.gearbox.power_rpm = rpm.min(file.red_line).max(lowest);
                });
            }
            Handle::Gear(i) => {
                let field = format!("gearbox.ratios[{i}]");
                doc.edit("Vehicles.Engine.GearRatio", field, cx, |file| {
                    let gears = &mut file.gearbox.ratios;
                    let below = i.checked_sub(1).and_then(|i| gears.get(i));
                    let high = below.map_or(50.0, |ratio| ratio - GEARS_APART);
                    let low = gears.get(i + 1).map_or(0.05, |ratio| ratio + GEARS_APART);
                    if let (Some(ratio), Some(gear)) = (ratio, gears.get_mut(i)) {
                        *gear = (ratio.min(high).max(low) * 100.0).round() / 100.0;
                    }
                });
            }
        });
    }

    fn let_go(&mut self, cx: &mut Context<Self>) {
        if self.drag.take().is_some() {
            self.doc.update(cx, |doc, _| doc.end_gesture());
            cx.notify();
        }
    }

    fn paint(&self, window: &mut Window, cx: &mut App) {
        let file = self.doc.read(cx).value().clone();
        match self.view {
            View::Torque => self.paint_torque(&file, window, cx),
            View::Pull => self.paint_pull(&file, window, cx),
        }
    }
}

impl Render for EngineChart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        drag::element(self, "engine-chart", cx)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{Car, drive_of, matching, peak};
    use crate::common::chart::Axis;
    use crate::common::project::{EXAMPLE, Example};
    use vehicles_assets::{Document as _, EngineFile, Files as _, VehicleFile, resolve};
    use vehicles_sim::bench::{Bench, Track};
    use vehicles_sim::spec::VehicleSpec;
    use vehicles_sim::state::Step;
    use vehicles_sim::state::{Controls, Selector};

    fn hatchback() -> (Arc<VehicleSpec>, EngineFile) {
        let car = VehicleFile::load(&Example.text(EXAMPLE).unwrap()).unwrap();
        let car = resolve(&car, &Example, &Default::default()).unwrap();
        let engine = Example.text("examples/engines/small_petrol.vengine");
        let engine = EngineFile::load(&engine.unwrap()).unwrap();
        (car.vehicle.spec, engine)
    }

    #[::core::prelude::v1::test]
    fn the_chart_draws_the_engine_that_is_simulated() {
        let (spec, file) = hatchback();
        let simulated = spec.drive.clone().unwrap();
        assert_eq!(drive_of(&file, &simulated), simulated);
    }

    #[::core::prelude::v1::test]
    fn the_top_speed_is_the_one_the_vehicle_reaches() {
        let (spec, file) = hatchback();
        let car = Car::of(&spec).unwrap();
        let said = car.top_speed(&drive_of(&file, &car.drive)).unwrap();
        let mut bench = Bench::new(spec, Track::LEVEL).unwrap();
        let step = Step::default();
        let go = Controls {
            throttle: 1.0,
            engine_on: true,
            selector: Selector::Drive,
            ..Controls::default()
        };
        while bench.time < 150.0 {
            bench.step(&go, &step);
        }
        let reached = bench.linear.length();
        let off = (said / reached - 1.0).abs();
        assert!(off < 0.05, "said {said} m/s, reached {reached} m/s");
    }

    #[::core::prelude::v1::test]
    fn the_second_axis_has_the_marks_of_the_first() {
        let axis = matching(Axis::new(0.0, 200.0, 50.0), 84.0);
        assert_eq!((axis.to, axis.step), (100.0, 25.0));
        assert_eq!(peak(|x| 4.0 - (x - 1.0).powi(2), 0.0, 2.0), (4.0, 1.0));
    }
}
