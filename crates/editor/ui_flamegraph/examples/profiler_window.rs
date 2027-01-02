//! The profiler window alone, to work on it without starting the editor:
//!
//! ```text
//! cargo run --release -p ui_flamegraph --example profiler_window -- [recording.pprec | recording.db]
//! ```
//!
//! It opens the real [`ui_flamegraph::FlamegraphWindow`] with the editor's
//! default theme. Recording "this editor" here records this small host, which
//! runs a pretend 60 fps frame loop so a recording has scopes and frames.
//!
//! `PROFILER_SCRIPT=<file>` drives the window with real input events and
//! saves pictures of it, one command per line (coordinates in window pixels):
//! `wait <ms>`, `shot <png>`, `move <x> <y>`, `click <x> <y>`,
//! `drag <x0> <y0> <x1> <y1>`, `wheel <x> <y> <dy>`, `key <keystroke>`,
//! `spin <x> <y> <dy> <count>`, `hover <x0> <x1> <y> <count>`, `mark <word>`,
//! `quit`.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "an example run from a terminal: what it prints is its report"
)]
#![expect(clippy::disallowed_methods)]

use std::path::PathBuf;
use std::time::Duration;

use gpui::{
    point, px, AppContext as _, AsyncApp, Modifiers, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, PlatformInput, ScrollDelta, ScrollWheelEvent, WindowHandle,
};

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
            gpui::ElementId::Name("profiler-window".into()),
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
            Some("wheel") => {
                let (x, y) = (number(1), number(2));
                send(window, cx, mouse_move(x, y, false));
                pause(cx, 120).await;
                send(
                    window,
                    cx,
                    PlatformInput::ScrollWheel(ScrollWheelEvent {
                        position: point(px(x), px(y)),
                        delta: ScrollDelta::Pixels(point(px(0.0), px(number(3)))),
                        modifiers: Modifiers::default(),
                        touch_phase: gpui::TouchPhase::Moved,
                    }),
                );
            }
            // `spin <x> <y> <dy> <count>`: wheel events as fast as the
            // window takes them, zooming out and back, to time frames.
            Some("spin") => {
                let (x, y) = (number(1), number(2));
                send(window, cx, mouse_move(x, y, false));
                pause(cx, 120).await;
                let count = number(4) as u32;
                let started = std::time::Instant::now();
                for i in 0..count {
                    let dy = if (i / 20) % 2 == 0 {
                        number(3)
                    } else {
                        -number(3)
                    };
                    send(
                        window,
                        cx,
                        PlatformInput::ScrollWheel(ScrollWheelEvent {
                            position: point(px(x), px(y)),
                            delta: ScrollDelta::Pixels(point(px(0.0), px(dy))),
                            modifiers: Modifiers::default(),
                            touch_phase: gpui::TouchPhase::Moved,
                        }),
                    );
                    pause(cx, 1).await;
                }
                println!(
                    "script: spin of {count} took {:.0} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
            // `hover <x0> <x1> <y> <count>`: pointer moves across the window.
            Some("hover") => {
                let (x0, x1, y) = (number(1), number(2), number(3));
                let count = number(4).max(1.0) as u32;
                let started = std::time::Instant::now();
                for i in 0..count {
                    let t = i as f32 / count as f32;
                    send(window, cx, mouse_move(x0 + (x1 - x0) * t, y, false));
                    pause(cx, 1).await;
                }
                println!(
                    "script: hover of {count} took {:.0} ms",
                    started.elapsed().as_secs_f64() * 1000.0
                );
            }
            Some("mark") => println!("script: mark {}", words.get(1).unwrap_or(&"")),
            Some("key") => {
                if let Some(Ok(keystroke)) = words.get(1).map(|k| gpui::Keystroke::parse(k)) {
                    let _ = window.update(cx, |_, window, cx| {
                        window.dispatch_keystroke(keystroke, cx);
                    });
                }
            }
            Some("quit") => {
                cx.update(|cx| cx.quit());
            }
            _ => {}
        }
    }
}

/// Something to record: scopes that take real time, and a frame mark.
async fn demo_frames(executor: gpui::BackgroundExecutor) {
    loop {
        let start = std::time::Instant::now();
        {
            profiling::profile_scope!("Demo::frame");
            for (name, micros) in [("Demo::simulate", 900), ("Demo::cull", 400)] {
                let _scope = profiling::scope::ProfileScope::new(name);
                let until = std::time::Instant::now() + Duration::from_micros(micros);
                while std::time::Instant::now() < until {
                    std::hint::spin_loop();
                }
            }
        }
        profiling::record_frame("Demo", start.elapsed().as_secs_f32() * 1000.0);
        executor.timer(Duration::from_millis(16)).await;
    }
}

fn main() {
    let recording = std::env::args().nth(1).map(PathBuf::from);
    let script =
        std::env::var_os("PROFILER_SCRIPT").and_then(|path| std::fs::read_to_string(path).ok());
    gpui::Application::new()
        .with_assets(ui::assets::Assets)
        .run(move |cx| {
            ui::init(cx);
            ui::themes::init(cx);
            let options = gpui::WindowOptions {
                window_bounds: Some(gpui::WindowBounds::Windowed(gpui::Bounds {
                    origin: gpui::point(gpui::px(40.0), gpui::px(40.0)),
                    size: gpui::size(gpui::px(1600.0), gpui::px(980.0)),
                })),
                titlebar: Some(ui::TitleBar::title_bar_options()),
                ..Default::default()
            };
            let recording = recording.clone();
            let opened = cx.open_window(options, move |window, cx| {
                let view = ui_flamegraph::FlamegraphWindow::new(window, cx);
                if let Some(path) = recording {
                    view.update(cx, |view, cx| view.open_recording(path, cx));
                }
                cx.new(|cx| ui::Root::new(view.into(), window, cx))
            });
            match opened {
                Ok(window) => {
                    if let Some(script) = script {
                        cx.spawn(async move |cx| run_script(window, cx, script).await)
                            .detach();
                    }
                }
                Err(e) => {
                    eprintln!("could not open the window: {e}");
                    cx.quit();
                }
            }
            cx.background_spawn(demo_frames(cx.background_executor().clone()))
                .detach();
            cx.activate(true);
        });
}
