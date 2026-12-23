//! The grip chart: how much of its load a tire turns into force, and where
//! that peaks and slides. Both points can be dragged; the inspector has the
//! same values for the keyboard.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Context, DispatchPhase, Entity, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render,
    Styled as _, Subscription, Window, canvas, div, point, px,
};
use rust_i18n::t;
use ui::ActiveTheme as _;
use vehicles_assets::WheelFile;
use vehicles_assets::units::from_degrees;
use vehicles_sim::bench::{Driver, Test};
use vehicles_sim::spec::{SurfaceGrip, SurfaceIndex, TireSpec};
use vehicles_sim::tire::steady;

use crate::common::bench::{Bench, Drive};
use crate::common::chart::{Align, Axis, Plot, dashed, dot, line, text};
use crate::common::document::Document;

/// How close to a point the pointer takes hold of it.
const REACH: f32 = 16.0;

/// Which way the tire pushes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// Sideways, over the slip angle in degrees.
    Cornering,
    /// Along, over the slip ratio.
    Driving,
}

impl Way {
    /// Its place in `tire.grip`.
    fn index(self) -> usize {
        match self {
            Self::Cornering => 1,
            Self::Driving => 0,
        }
    }

    fn peak(self, file: &WheelFile) -> f64 {
        match self {
            Self::Cornering => file.tire.peak_angle,
            Self::Driving => file.tire.peak_slip,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Handle {
    Peak,
    Sliding,
}

/// The tire of `file` alone, on ground of full grip and on `surface`.
pub(crate) fn tire_of(file: &WheelFile, surface: Option<&str>) -> TireSpec {
    let mut file = file.clone();
    file.repair();
    let on = surface.and_then(|name| file.surfaces.get(name));
    let of = |grip: f64| SurfaceGrip {
        grip: grip as f32,
        rolling: 1.0,
        drag: 0.0,
    };
    let data = &file.tire;
    TireSpec {
        grip: data.grip.map(|grip| grip as f32),
        peak_slip: data.peak_slip as f32,
        peak_angle: from_degrees(data.peak_angle),
        slide: data.slide as f32,
        load_sensitivity: data.load_sensitivity as f32,
        reference_load: data.reference_load as f32,
        relaxation: data.relaxation as f32,
        rolling_resistance: data.rolling_resistance as f32,
        surfaces: vec![of(1.0), of(on.map_or(1.0, |on| on.grip))],
    }
}

/// Force over load at the rated load.
fn grip_at(tire: &TireSpec, surface: u16, way: Way, x: f32) -> f32 {
    let load = tire.reference_load;
    let on = SurfaceIndex(surface);
    let force = match way {
        Way::Cornering => steady(tire, on, load, 0.0, x.to_radians()).y,
        Way::Driving => steady(tire, on, load, x, 0.0).x,
    };
    force.abs() / load
}

/// The share a sliding tire keeps with which `tire` has `grip` at `x`.
fn slide_for(tire: &TireSpec, way: Way, x: f32, grip: f32) -> f64 {
    let (mut low, mut high) = (0.0f32, 0.98f32);
    let mut tire = tire.clone();
    for _ in 0..24 {
        tire.slide = (low + high) * 0.5;
        if grip_at(&tire, 0, way, x) < grip {
            low = tire.slide;
        } else {
            high = tire.slide;
        }
    }
    (f64::from(high) * 100.0).round() / 100.0
}

/// The slip angle of the front and of the rear tires, degrees, when the
/// vehicle turned hardest on the circle.
fn at_the_limit(drive: &Drive) -> Option<[f32; 2]> {
    let Driver::Circle { radius, .. } = Test::Corner.course().driver else {
        return None;
    };
    let samples = drive.run.samples.iter().enumerate();
    let on_circle = samples.filter(|(_, sample)| {
        let out = glam::Vec2::new(sample.position.x - radius, sample.position.z);
        (out.length() - radius).abs() < 2.0
    });
    let hardest = on_circle.max_by(|(_, a), (_, b)| {
        let (a, b) = (a.readout.acceleration.y, b.readout.acceleration.y);
        a.total_cmp(&b)
    });
    let (sample, _) = hardest?;
    let of_axle = |axle: usize| {
        let wheels = drive.spec.wheels.iter().enumerate();
        let angles: Vec<f32> = wheels
            .filter(|(_, wheel)| wheel.axle == axle)
            .filter_map(|(i, _)| Some(drive.run.wheel(sample, i)?.slip_angle.abs()))
            .collect();
        (angles.iter().sum::<f32>() / angles.len().max(1) as f32).to_degrees()
    };
    Some([of_axle(0), of_axle(drive.spec.axles.len().checked_sub(1)?)])
}

fn axes(file: &WheelFile, way: Way) -> (Axis, Axis) {
    let grip = file.tire.grip[way.index()] as f32;
    let y = if grip <= 1.55 {
        Axis::new(0.0, 1.6, 0.4)
    } else {
        Axis::around(0.0, grip * 1.1)
    };
    let peak = way.peak(file) as f32;
    let x = match way {
        Way::Cornering if peak <= 20.0 => Axis::new(0.0, 25.0, 5.0),
        Way::Driving if peak <= 0.4 => Axis::new(0.0, 0.5, 0.1),
        _ => Axis::around(0.0, peak * 1.25),
    };
    (x, y)
}

struct Drag {
    handle: Handle,
    /// Kept while dragging, so the chart holds still under the pointer.
    axes: (Axis, Axis),
}

pub struct GripChart {
    doc: Entity<Document<WheelFile>>,
    bench: Entity<Bench>,
    pub(crate) way: Way,
    /// Drawn beside the tire's own curve.
    pub(crate) surface: Option<String>,
    drag: Option<Drag>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    _drawn_again: [Subscription; 2],
}

impl GripChart {
    pub fn new(
        doc: Entity<Document<WheelFile>>,
        bench: Entity<Bench>,
        cx: &mut Context<Self>,
    ) -> Self {
        let on_edit = cx.observe(&doc, |_, _, cx| cx.notify());
        let on_run = cx.observe(&bench, |_, _, cx| cx.notify());
        Self {
            doc,
            bench,
            way: Way::Cornering,
            surface: None,
            drag: None,
            bounds: Rc::default(),
            _drawn_again: [on_edit, on_run],
        }
    }

    fn plot(&self, file: &WheelFile) -> Plot {
        let held = self.drag.as_ref().map(|drag| drag.axes);
        let (x, y) = held.unwrap_or_else(|| axes(file, self.way));
        Plot::new(self.bounds.get(), [44.0, 30.0, 18.0, 38.0], x, y)
    }

    /// Where the two draggable points are.
    pub(crate) fn handles(&self, cx: &App) -> [(Handle, Point<Pixels>); 2] {
        let file = self.doc.read(cx).value();
        let (plot, tire) = (self.plot(file), tire_of(file, None));
        let peak = match self.way {
            Way::Cornering => tire.peak_angle.to_degrees(),
            Way::Driving => tire.peak_slip,
        };
        let end = plot.x.to;
        [
            (Handle::Peak, plot.at(peak, tire.grip[self.way.index()])),
            (
                Handle::Sliding,
                plot.at(end, grip_at(&tire, 0, self.way, end)),
            ),
        ]
    }

    fn press(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let doc = self.doc.read(cx);
        if !doc.is_open() {
            return;
        }
        let axes = axes(doc.value(), self.way);
        let far = |to: Point<Pixels>| {
            let off = at - to;
            f32::from(off.x).hypot(f32::from(off.y))
        };
        let nearest = self
            .handles(cx)
            .into_iter()
            .map(|(handle, place)| (handle, far(place)))
            .min_by(|a, b| a.1.total_cmp(&b.1));
        if let Some((handle, _)) = nearest.filter(|(_, far)| *far <= REACH) {
            self.drag = Some(Drag { handle, axes });
            cx.notify();
        }
    }

    fn pull(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(drag) = &self.drag else { return };
        let (handle, way) = (drag.handle, self.way);
        let file = self.doc.read(cx).value();
        let plot = self.plot(file);
        let (x, grip) = plot.value(at);
        let tire = tire_of(file, None);
        let round = |value: f32, digits: f64| (f64::from(value) * digits).round() / digits;
        self.doc.update(cx, |doc, cx| match handle {
            Handle::Peak => {
                let field = format!("chart.peak.{}", way.index());
                doc.edit("Vehicles.Wheel.EditPeak", field, cx, |file| {
                    // Past the peak there must be room to slide in.
                    let x = x.clamp(plot.x.to * 0.04, plot.x.to * 0.8);
                    match way {
                        Way::Cornering => file.tire.peak_angle = round(x, 10.0),
                        Way::Driving => file.tire.peak_slip = round(x, 200.0),
                    }
                    file.tire.grip[way.index()] = round(grip.max(0.05), 100.0);
                });
            }
            Handle::Sliding => {
                let slide = slide_for(&tire, way, plot.x.to, grip);
                doc.edit("Vehicles.Wheel.EditSlide", "chart.slide", cx, |file| {
                    file.tire.slide = slide;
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
        let theme = cx.theme();
        let (own, other) = (theme.info, theme.warning);
        let (foreground, muted, back) =
            (theme.foreground, theme.muted_foreground, theme.background);
        let file = self.doc.read(cx).value().clone();
        let tire = tire_of(&file, self.surface.as_deref());
        let (plot, way) = (self.plot(&file), self.way);
        let along = match way {
            Way::Cornering => t!("Vehicles.Wheel.SlipAngle"),
            Way::Driving => t!("Vehicles.Wheel.Slip"),
        };
        plot.grid(Some(along.to_string().into()), window, cx);
        let above = plot.area.origin - point(px(0.0), px(22.0));
        let title = t!("Vehicles.Wheel.Grip").to_string();
        text(title, above, Align::Left, foreground, window, cx);

        let curve = |surface: u16| -> Vec<_> {
            let points = (0..=160).map(|i| plot.x.to * i as f32 / 160.0);
            points
                .map(|x| plot.at(x, grip_at(&tire, surface, way, x)))
                .collect()
        };
        if let Some(name) = &self.surface {
            let points = curve(1);
            dashed(&points, 2.0, other, window);
            if let Some(end) = points.last() {
                let at = *end - point(px(4.0), px(18.0));
                text(name.clone(), at, Align::Right, other, window, cx);
            }
        }
        line(&curve(0), 2.5, own, window);

        let [(_, peak), (_, sliding)] = self.handles(cx);
        for at in [peak, sliding] {
            dot(at, 7.0, back, Some(foreground), window);
        }
        let at = peak - point(px(0.0), px(26.0));
        let label = t!("Vehicles.Wheel.PeakHandle").to_string();
        text(label, at, Align::Centre, foreground, window, cx);
        let at = sliding + point(px(-4.0), px(12.0));
        let label = t!("Vehicles.Wheel.SlidingHandle").to_string();
        text(label, at, Align::Right, muted, window, cx);

        // Where the tires were in the test that is shown.
        let bench = self.bench.read(cx);
        let cornered = bench.shown().filter(|shown| shown.test == Test::Corner);
        let limit = cornered.and_then(|shown| at_the_limit(shown.now.as_ref().ok()?));
        let Some(angles) = limit.filter(|_| way == Way::Cornering) else {
            return;
        };
        let names = [
            (t!("Vehicles.Wheel.FrontTires"), -34.0),
            (t!("Vehicles.Wheel.RearTires"), 34.0),
        ];
        for (angle, (name, down)) in angles.into_iter().zip(names) {
            let angle = angle.min(plot.x.to);
            let at = plot.at(angle, grip_at(&tire, 0, way, angle));
            let label = at + point(px(30.0), px(down));
            line(&[at, label], 1.0, muted, window);
            dot(at, 4.5, foreground, None, window);
            let label = label + point(px(4.0), px(-7.0));
            text(name.to_string(), label, Align::Left, foreground, window, cx);
        }
    }
}

impl Render for GripChart {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (view, cell) = (cx.entity(), self.bounds.clone());
        let id = view.entity_id();
        let dragging = self.drag.is_some();
        div()
            .id("grip-chart")
            .debug_selector(|| "grip-chart".into())
            .size_full()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, _, cx| this.press(event.position, cx)),
            )
            .child(
                canvas(
                    move |bounds, window, _| {
                        if cell.replace(bounds) != bounds {
                            window.on_next_frame(move |_, cx| cx.notify(id));
                        }
                    },
                    move |_, (), window, cx| {
                        // The chart is read here only; nothing is changed.
                        view.update(cx, |this, cx| this.paint(window, cx));
                        if !dragging {
                            return;
                        }
                        // Followed over the whole window until let go.
                        let pulled = view.clone();
                        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                pulled.update(cx, |this, cx| match event.pressed_button {
                                    Some(MouseButton::Left) => this.pull(event.position, cx),
                                    _ => this.let_go(cx),
                                });
                            }
                        });
                        let freed = view.clone();
                        window.on_mouse_event(move |_: &MouseUpEvent, phase, _, cx| {
                            if phase == DispatchPhase::Capture {
                                freed.update(cx, |this, cx| this.let_go(cx));
                            }
                        });
                    },
                )
                .size_full(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Way, grip_at, slide_for, tire_of};
    use vehicles_assets::{Document as _, VehicleFile, WheelFile, resolve};
    use vehicles_sim::spec::TireSpec;

    use crate::common::project::{EXAMPLE, Example};

    #[::core::prelude::v1::test]
    fn the_chart_draws_the_tire_that_is_simulated() {
        use vehicles_assets::Files as _;
        let car = VehicleFile::load(&Example.text(EXAMPLE).unwrap()).unwrap();
        let simulated = resolve(&car, &Example, &Default::default()).unwrap();
        let wheel = Example.text("examples/wheels/road16.vwheel").unwrap();
        let wheel = WheelFile::load(&wheel).unwrap();
        let simulated = simulated.vehicle.spec.wheels[0].tire.clone();
        let drawn = TireSpec {
            surfaces: simulated.surfaces.clone(),
            ..tire_of(&wheel, None)
        };
        assert_eq!(drawn, simulated);
    }

    #[::core::prelude::v1::test]
    fn a_dragged_end_of_the_curve_finds_its_slide() {
        let tire = tire_of(&WheelFile::default(), None);
        for (way, end) in [(Way::Cornering, 25.0), (Way::Driving, 0.5)] {
            let mut wanted = tire.clone();
            wanted.slide = 0.6;
            let grip = grip_at(&wanted, 0, way, end);
            assert!((slide_for(&tire, way, end, grip) - 0.6).abs() < 0.011);
        }
    }
}
