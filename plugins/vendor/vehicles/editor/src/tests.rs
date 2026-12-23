//! The editors without a window on a screen: a file is opened, edited, undone
//! and saved, and the test is driven again each time.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Entity, Modifiers, MouseButton, TestAppContext, VisualTestContext, point, px,
    size,
};
use ui::dock::Panel as _;
use vehicles_assets::{Files as _, WheelFile};

use crate::common::bench::TestCar;
use crate::common::project::Example;
use crate::common::words;
use crate::wheel::{View, Way, WheelEditor};

const WHEEL: &str = "examples/wheels/road16.vwheel";

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..2 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
}

/// Draws until `done`: tasks run on their own threads.
fn until(cx: &mut VisualTestContext, what: &str, done: impl Fn(&mut VisualTestContext) -> bool) {
    let started = Instant::now();
    loop {
        draw(cx);
        if done(cx) {
            return;
        }
        let waited = started.elapsed();
        assert!(waited < Duration::from_secs(60), "never happened: {what}");
        cx.executor().advance_clock(Duration::from_millis(500));
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Open {
    folder: tempfile::TempDir,
    path: PathBuf,
    editor: Entity<WheelEditor>,
}

/// The shipped wheel, with `change` made to its text, in an editor `width`
/// pixels wide.
fn open(
    cx: &mut TestAppContext,
    width: f32,
    change: impl FnOnce(&mut serde_json::Value),
) -> (Open, &mut VisualTestContext) {
    cx.executor().allow_parking();
    cx.update(|cx| {
        ui::init(cx);
        ui::themes::init(cx);
    });
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("test.vwheel");
    let text = Example.text(WHEEL).unwrap();
    let mut file: serde_json::Value = serde_json::from_str(&text).unwrap();
    change(&mut file);
    write(&path, &file);
    let mut editor = None;
    let opened = path.clone();
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| WheelEditor::new(opened, None, None, "tests", window, cx));
        editor = Some(view.clone());
        ui::Root::new(view.into(), window, cx)
    });
    cx.simulate_resize(size(px(width), px(1000.0)));
    let editor = editor.unwrap();
    let open = Open {
        folder,
        path,
        editor,
    };
    (open, cx)
}

fn write(path: &Path, file: &serde_json::Value) {
    engine_fs::virtual_fs::write_file(path, file.to_string().as_bytes()).unwrap();
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::default());
    draw(cx);
}

impl Open {
    fn settle(&self, cx: &mut VisualTestContext) {
        until(cx, "the test was driven", |cx| {
            self.editor.read_with(cx, |editor, cx| {
                editor.doc.read(cx).is_open()
                    && editor.bench.read(cx).is_settled()
                    && editor.bench.read(cx).shown().is_some()
            })
        });
    }

    fn said(&self, cx: &mut VisualTestContext) -> (String, String) {
        self.editor.read_with(cx, |editor, cx| {
            let shown = editor.bench.read(cx).shown().cloned().unwrap();
            let [before, now] = [shown.before, shown.now].map(|driven| match driven {
                Ok(drive) => words::sentence(&drive).text,
                Err(why) => panic!("not driven: {why}"),
            });
            (before, now)
        })
    }

    fn value(&self, cx: &mut VisualTestContext) -> WheelFile {
        self.editor
            .read_with(cx, |editor, cx| editor.doc.read(cx).value().clone())
    }

    fn dirty(&self, cx: &mut VisualTestContext) -> bool {
        self.editor
            .read_with(cx, |editor, cx| editor.tab_unsaved(cx))
    }

    fn on_disk(&self) -> serde_json::Value {
        let text = engine_fs::virtual_fs::read_to_string(&self.path).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn edit(&self, cx: &mut VisualTestContext, change: impl FnOnce(&mut WheelFile)) {
        self.editor.update(cx, |editor, cx| {
            let doc = editor.doc.clone();
            doc.update(cx, |doc, cx| {
                doc.edit("Vehicles.Wheel.Cornering", "", cx, change);
            });
        });
    }
}

#[gpui::test]
fn a_wheel_is_edited_driven_again_undone_and_saved(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |file| {
        file["from_the_future"] = serde_json::json!({ "kept": [1, 2] });
        file["tire"]["also_new"] = serde_json::json!("kept");
    });
    open.settle(cx);
    let (_, first) = open.said(cx);
    assert!(!open.dirty(cx));

    // Typed into the field, as an author does.
    click(cx, "field-tire.grip[1]");
    cx.update(|window, cx| window.dispatch_action(Box::new(ui::input::SelectAll), cx));
    cx.simulate_input("0.5");
    draw(cx);
    assert_eq!(open.value(cx).tire.grip[1], 0.5);
    assert!(open.dirty(cx));
    open.settle(cx);
    let (before, now) = open.said(cx);
    assert_eq!(before, first, "what it is compared with stays");
    assert_ne!(now, first, "less grip corners differently");

    click(cx, "undo");
    open.settle(cx);
    assert_eq!(open.value(cx).tire.grip[1], 1.0);
    assert!(!open.dirty(cx));
    assert_eq!(open.said(cx).1, first);

    click(cx, "redo");
    click(cx, "save");
    until(cx, "saved", |cx| !open.dirty(cx));
    let saved = open.on_disk();
    assert_eq!(saved["tire"]["grip"][1], 0.5);
    assert_eq!(saved["from_the_future"]["kept"][1], 2);
    assert_eq!(saved["tire"]["also_new"], "kept");
    assert!(open.folder.path().exists());
}

#[gpui::test]
fn a_value_that_cannot_be_is_explained_where_it_is(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |file| file["radius"] = serde_json::json!(-1.0));
    until(cx, "the finding is shown", |cx| {
        cx.debug_bounds("finding-radius").is_some()
    });
    open.edit(cx, |file| file.radius = 0.31);
    draw(cx);
    assert!(cx.debug_bounds("finding-radius").is_none());
}

#[gpui::test]
fn a_change_from_elsewhere_is_taken_or_asked_about(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |_| ());
    open.settle(cx);
    let mut theirs = open.on_disk();
    let look = |cx: &mut VisualTestContext| {
        open.editor.update(cx, |editor, cx| {
            let doc = editor.doc.clone();
            doc.update(cx, |doc, cx| doc.look_again(cx));
        });
    };

    theirs["mass"] = serde_json::json!(20.0);
    write(&open.path, &theirs);
    look(cx);
    until(cx, "taken", |cx| open.value(cx).mass == 20.0);
    assert!(!open.dirty(cx));

    open.edit(cx, |file| file.width = 0.3);
    theirs["mass"] = serde_json::json!(30.0);
    write(&open.path, &theirs);
    look(cx);
    until(cx, "asked", |cx| cx.debug_bounds("keep-mine").is_some());
    assert_eq!(open.value(cx).mass, 20.0);
    click(cx, "load-theirs");
    let value = open.value(cx);
    assert_eq!((value.mass, value.width), (30.0, 0.205));
    assert!(!open.dirty(cx));
    open.settle(cx);
}

#[gpui::test]
fn a_newer_file_is_not_written_over(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |file| file["version"] = serde_json::json!(999));
    let doc = open.editor.read_with(cx, |editor, _| editor.doc.clone());
    until(cx, "read", |cx| {
        doc.read_with(cx, |doc, _| {
            matches!(doc.state(), crate::common::document::State::Newer(_))
        })
    });
    open.edit(cx, |file| file.mass = 1.0);
    doc.update(cx, |doc, cx| doc.save(cx));
    draw(cx);
    assert_eq!(open.on_disk()["version"], 999);
    assert_eq!(open.on_disk()["mass"], 17);
}

#[gpui::test]
fn a_surface_is_driven_on_changed_and_removed(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |_| ());
    open.settle(cx);
    let road = open.said(cx).1;
    click(cx, "surface-ice");
    open.settle(cx);
    assert_ne!(open.said(cx).1, road, "ice holds less");

    let change = |cx: &mut VisualTestContext, to: Option<&str>| {
        let to = to.map(str::to_owned);
        open.editor.update(cx, |editor, cx| {
            editor.put_surface(Some("ice".into()), to, cx);
        });
        draw(cx);
    };
    change(cx, Some("snow"));
    let value = open.value(cx);
    assert!(!value.surfaces.contains_key("ice"));
    assert_eq!(value.surfaces["snow"].grip, 0.12);
    let shown = |cx: &mut VisualTestContext| {
        open.editor
            .read_with(cx, |editor, cx| editor.chart.read(cx).surface.clone())
    };
    assert_eq!(shown(cx).as_deref(), Some("snow"));
    click(cx, "undo");
    assert_eq!(open.value(cx).surfaces["ice"].grip, 0.12);

    click(cx, "surface-ice");
    change(cx, None);
    assert!(!open.value(cx).surfaces.contains_key("ice"));
    assert_eq!(shown(cx), None);
    open.settle(cx);
}

#[gpui::test]
fn the_peak_is_dragged_as_one_step(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |_| ());
    open.settle(cx);
    let peak = open
        .editor
        .read_with(cx, |editor, cx| editor.chart.read(cx).handles(cx)[0].1);
    let to = peak + point(px(60.0), px(30.0));
    let none = Modifiers::default();
    cx.simulate_mouse_down(peak, MouseButton::Left, none);
    draw(cx);
    cx.simulate_mouse_move(peak + point(px(20.0), px(5.0)), MouseButton::Left, none);
    draw(cx);
    cx.simulate_mouse_move(to, MouseButton::Left, none);
    draw(cx);
    cx.simulate_mouse_up(to, MouseButton::Left, none);
    draw(cx);
    let value = open.value(cx);
    assert!(value.tire.peak_angle > 8.0 && value.tire.grip[1] < 1.0);
    let there = open
        .editor
        .read_with(cx, |editor, cx| editor.chart.read(cx).handles(cx)[0].1);
    let off = there - to;
    assert!(f32::from(off.x).abs() < 4.0 && f32::from(off.y).abs() < 4.0);
    click(cx, "undo");
    assert_eq!(open.value(cx).tire.peak_angle, 8.0);
    assert_eq!(open.value(cx).tire.grip[1], 1.0);
}

#[gpui::test]
fn the_view_is_drawn_only_while_it_is_in_front(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 1200.0, |_| ());
    open.settle(cx);
    let visible = |cx: &mut VisualTestContext| {
        open.editor
            .read_with(cx, |editor, cx| editor.viewport.read(cx).is_visible())
    };
    assert!(!visible(cx));
    click(cx, "view-2");
    assert!(visible(cx));
    cx.update(|window, cx| {
        open.editor
            .update(cx, |editor, cx| editor.set_active(false, window, cx));
    });
    assert!(!visible(cx));
    cx.update(|window, cx| {
        open.editor
            .update(cx, |editor, cx| editor.set_active(true, window, cx));
    });
    assert!(visible(cx));
    open.editor.update(cx, |editor, cx| {
        editor.show_view(View::Grip(Way::Driving), cx)
    });
    assert!(!visible(cx));
}

#[gpui::test]
fn every_test_is_driven_in_a_narrow_pane(cx: &mut TestAppContext) {
    let (open, cx) = open(cx, 420.0, |_| ());
    open.settle(cx);
    let pane = cx.debug_bounds("grip-chart").unwrap();
    assert!(pane.right() <= px(420.0), "nothing is cut off");
    for test in ["test-1", "test-2", "test-3", "test-4"] {
        click(cx, test);
        open.settle(cx);
        assert!(!open.said(cx).1.is_empty());
    }
    // The shipped car is there without a project.
    open.editor.update(cx, |editor, cx| {
        let bench = editor.bench.clone();
        bench.update(cx, |bench, cx| bench.set_car(TestCar::Example, cx));
    });
    open.settle(cx);
    let car = open
        .editor
        .read_with(cx, |editor, cx| editor.bench.read(cx).car_name());
    assert_eq!(car.as_deref(), Some("hatchback.vehicle"));
}
