//! The Nebula window alone, to work on it without starting the editor:
//!
//! ```text
//! cargo run --release -p ui_nebula --example nebula_window -- [session.pprec]
//! ```
//!
//! With the feature `cluster` and `--cluster` in place of a session, it shows
//! the cluster that `NEBULA_COORDINATORS` and `NEBULA_SUBMIT_KEY` name. It
//! then has two pretend builders for the build check: `test.sleep`, which
//! `nebula-testhost` offers, and `bake.lightmap`, which it does not.
//!
//! With `NEBULA_BUILD=<folder>` it records as the editor does and builds while
//! the window is open: it writes small Rust crates into the folder and
//! compiles them with `rustc`, one of them with an error.
//!
//! `NEBULA_SCRIPT=<file>` drives the window with real input events and saves
//! pictures of it, one command per line (coordinates in window pixels):
//! `wait <ms>`, `shot <png>`, `move <x> <y>`, `click <x> <y>`,
//! `drag <x0> <y0> <x1> <y1>`, `wheel <x> <y> <dy>`, `zoom <x> <y> <dy>` (the
//! wheel with Ctrl), `quit`.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "an example run from a terminal: what it prints is its report"
)]
#![expect(clippy::disallowed_methods)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    point, px, AppContext as _, AsyncApp, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollWheelEvent, WindowHandle,
};
use pulsar_nebula::proto::{BuildId, JobSpec, LaneKind, Step};
use pulsar_nebula::{Build, JobContext, Status};

fn send(window: WindowHandle<ui::Root>, cx: &mut AsyncApp, input: PlatformInput) {
    let result = window.update(cx, |_, window, cx| {
        window.dispatch_event(input, cx);
    });
    if let Err(e) = result {
        eprintln!("script: {e}");
    }
}

fn mouse_move(x: f32, y: f32, pressed: bool) -> PlatformInput {
    PlatformInput::MouseMove(MouseMoveEvent {
        position: point(px(x), px(y)),
        pressed_button: pressed.then_some(MouseButton::Left),
        modifiers: Modifiers::default(),
    })
}

fn mouse_down(x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseDown(MouseDownEvent {
        button: MouseButton::Left,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
        first_mouse: false,
    })
}

fn mouse_up(x: f32, y: f32) -> PlatformInput {
    PlatformInput::MouseUp(MouseUpEvent {
        button: MouseButton::Left,
        position: point(px(x), px(y)),
        modifiers: Modifiers::default(),
        click_count: 1,
    })
}

async fn pause(cx: &mut AsyncApp, ms: u64) {
    cx.background_executor()
        .timer(Duration::from_millis(ms))
        .await;
}

async fn shot(window: WindowHandle<ui::Root>, cx: &mut AsyncApp, path: PathBuf) {
    // Draw once more so the picture has what the last command changed.
    let _ = window.update(cx, |_, window, _| window.refresh());
    pause(cx, 250).await;
    let request = window.update(cx, |_, window, _| {
        let capture = window.capture_element_from_last_frame(
            gpui::ElementId::Name("nebula-window".into()),
            gpui::size(gpui::DevicePixels(1600).0 as u32, 1000),
        );
        window.refresh();
        capture
    });
    let Ok(Some(receiver)) = request else {
        eprintln!("script: the window could not be captured");
        return;
    };
    match receiver.await {
        Ok(capture) => {
            let saved = image::save_buffer(
                &path,
                &capture.rgba,
                capture.width,
                capture.height,
                image::ExtendedColorType::Rgba8,
            );
            match saved {
                Ok(()) => println!(
                    "script: saved {} ({}x{})",
                    path.display(),
                    capture.width,
                    capture.height
                ),
                Err(e) => eprintln!("script: {}: {e}", path.display()),
            }
        }
        Err(_) => eprintln!("script: the capture was dropped"),
    }
}

async fn run_script(window: WindowHandle<ui::Root>, cx: &mut AsyncApp, script: String) {
    for line in script.lines() {
        let words: Vec<&str> = line.split_whitespace().collect();
        let number = |i: usize| {
            words
                .get(i)
                .and_then(|w| w.parse::<f32>().ok())
                .unwrap_or(0.0)
        };
        match words.first().copied() {
            Some("wait") => pause(cx, number(1) as u64).await,
            Some("shot") => {
                if let Some(path) = words.get(1) {
                    shot(window, cx, PathBuf::from(path)).await;
                }
            }
            Some("move") => send(window, cx, mouse_move(number(1), number(2), false)),
            Some("click") => {
                let (x, y) = (number(1), number(2));
                send(window, cx, mouse_move(x, y, false));
                pause(cx, 120).await;
                send(window, cx, mouse_down(x, y));
                pause(cx, 40).await;
                send(window, cx, mouse_up(x, y));
            }
            Some("drag") => {
                let (x0, y0, x1, y1) = (number(1), number(2), number(3), number(4));
                send(window, cx, mouse_move(x0, y0, false));
                pause(cx, 120).await;
                send(window, cx, mouse_down(x0, y0));
                for step in 1..=12 {
                    let t = step as f32 / 12.0;
                    pause(cx, 20).await;
                    send(
                        window,
                        cx,
                        mouse_move(x0 + (x1 - x0) * t, y0 + (y1 - y0) * t, true),
                    );
                }
                send(window, cx, mouse_up(x1, y1));
            }
            Some(what @ ("wheel" | "zoom")) => {
                let (x, y) = (number(1), number(2));
                send(window, cx, mouse_move(x, y, false));
                pause(cx, 120).await;
                send(
                    window,
                    cx,
                    PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: point(px(x), px(y)),
                        delta: ScrollDelta::Pixels(point(px(0.0), px(number(3)))),
                        modifiers: Modifiers {
                            control: what == "zoom",
                            ..Default::default()
                        },
                        touch_phase: gpui::TouchPhase::Moved,
                    }),
                );
            }
            Some("quit") => {
                cx.update(|cx| cx.quit());
            }
            _ => {}
        }
    }
}

/// Draw frames while a script runs: a picture is taken of the next frame, and
/// a window that nothing changes draws none.
fn keep_drawing(view: gpui::WeakEntity<ui_nebula::NebulaWindow>, cx: &mut gpui::App) {
    cx.spawn(async move |cx| {
        while view.update(cx, |_, cx| cx.notify()).is_ok() {
            pause(cx, 100).await;
        }
    })
    .detach();
}

/// Compile one source file; what the compiler says becomes the job's output.
fn compile(
    folder: PathBuf,
    name: String,
    source: String,
) -> impl FnOnce(&JobContext<'_>) -> Result<Status, String> + Send {
    move |context| {
        context.step(Step::Fetch);
        let path = folder.join(format!("{name}.rs"));
        std::fs::write(&path, source).map_err(|e| e.to_string())?;
        context.step(Step::Run);
        let output = std::process::Command::new("rustc")
            .args([
                "--crate-type",
                "lib",
                "--edition",
                "2021",
                "-O",
                "--out-dir",
            ])
            .arg(&folder)
            .arg(&path)
            .output()
            .map_err(|e| e.to_string())?;
        let said = String::from_utf8_lossy(&output.stderr);
        for line in said.lines().filter(|l| !l.is_empty()) {
            context.log(line);
        }
        context.step(Step::Upload);
        if output.status.success() {
            Ok(Status::Done)
        } else {
            let first = said.lines().next().unwrap_or("rustc failed");
            Err(first.to_owned())
        }
    }
}

/// A real build of a few dozen crates.
fn build(folder: PathBuf) {
    if let Err(e) = std::fs::create_dir_all(&folder) {
        eprintln!("{}: {e}", folder.display());
        return;
    }
    let mut build = Build::new(BuildId::new());
    let mut first = None;
    for i in 0..48 {
        let mut source = String::new();
        for f in 0..(20 + (i * 37) % 400) {
            let _ = writeln!(
                source,
                "pub fn f{f}(x: u64) -> u64 {{ (0..x).map(|v| v.wrapping_mul({f})).sum() }}"
            );
        }
        if i == 40 {
            source.push_str("pub fn broken() -> u32 { \"not a number\" }\n");
        }
        let name = format!("unit_{i}");
        let mut spec = JobSpec::new(format!("Compile: {name}"), "rust.compile", LaneKind::Cpu);
        if let Some(first) = first.filter(|_| i % 5 == 0) {
            spec = spec.after(first);
        }
        let added = build.job(spec, compile(folder.clone(), name, source));
        match added {
            Ok(id) => first = first.or(Some(id)),
            Err(e) => eprintln!("{e}"),
        }
    }
    let report = pulsar_nebula::local().run(build);
    println!("build: succeeded {}", report.succeeded());
}

/// What the build check of the cluster view asks about.
#[cfg(feature = "cluster")]
mod builders {
    use pulsar_nebula::proto::LaneKind;
    use pulsar_nebula::{Builder, JobContext, Resources};

    fn build(_: &JobContext<'_>, _: &Resources, input: &[u8]) -> Result<Vec<u8>, String> {
        Ok(input.to_vec())
    }

    const fn builder(id: &'static str) -> Builder {
        Builder {
            origin: "engine:nebula_window",
            id,
            version: 1,
            lane: LaneKind::Cpu,
            build,
        }
    }

    pulsar_nebula::inventory::submit! { builder("test.sleep") }
    pulsar_nebula::inventory::submit! { builder("bake.lightmap") }
}

fn main() {
    let cluster = std::env::args().any(|a| a == "--cluster");
    let recording = std::env::args()
        .nth(1)
        .filter(|a| a != "--cluster")
        .map(PathBuf::from);
    let script =
        std::env::var_os("NEBULA_SCRIPT").and_then(|path| std::fs::read_to_string(path).ok());
    let folder = std::env::var_os("NEBULA_BUILD").map(PathBuf::from);
    gpui::Application::new()
        .with_assets(ui::assets::Assets)
        .run(move |cx| {
            ui::init(cx);
            ui::themes::init(cx);
            if let Some(folder) = folder.clone() {
                ui_nebula::live::install(cx);
                cx.background_spawn(async move { build(folder) }).detach();
            }
            let options = gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: gpui::point(gpui::px(40.0), gpui::px(40.0)),
                    size: gpui::size(gpui::px(1600.0), gpui::px(980.0)),
                })),
                titlebar: Some(ui::TitleBar::title_bar_options()),
                ..Default::default()
            };
            let recording = recording.clone();
            let scripted = script.is_some();
            let opened = cx.open_window(options, move |window, cx| {
                let view = ui_nebula::NebulaWindow::new(cx);
                if scripted {
                    keep_drawing(view.downgrade(), cx);
                }
                #[cfg(feature = "cluster")]
                if cluster {
                    view.update(cx, |view, cx| view.show_cluster(cx));
                }
                #[cfg(not(feature = "cluster"))]
                if cluster {
                    eprintln!("built without the feature `cluster`");
                }
                if let Some(path) = recording {
                    view.update(cx, |view, cx| view.open_recording(path, cx));
                }
                cx.new(|cx| ui::Root::new(view.into(), window, cx))
            });
            match opened {
                Ok(window) => {
                    if let Some(script) = script.clone() {
                        cx.spawn(async move |cx| run_script(window, cx, script).await)
                            .detach();
                    }
                }
                Err(e) => {
                    eprintln!("could not open the window: {e}");
                    cx.quit();
                }
            }
            cx.activate(true);
        });
}
