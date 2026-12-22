//! The join screen driven as a person would, with the fake sync engine.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_fs::sync_plan::{Action, Choice};
use gpui::{
    point, px, size, AppContext as _, Bounds, Modifiers, TestAppContext, VisualTestContext,
    WindowBounds, WindowOptions,
};

use super::{Detail, JoinScreen, Phase, Tab};
use crate::utils::{fake::FakeJoinBackend, format};
use engine_fs::sync::SyncMode;

struct Screen {
    screen: gpui::Entity<JoinScreen>,
    handle: gpui::AnyWindowHandle,
}

fn open(cx: &mut TestAppContext, fake: Arc<FakeJoinBackend>) -> Screen {
    open_at(cx, fake, 1100., 760.)
}

fn open_at(cx: &mut TestAppContext, fake: Arc<FakeJoinBackend>, w: f32, h: f32) -> Screen {
    cx.executor().allow_parking();
    cx.update(|cx| {
        ui::init(cx);
        ui::themes::init(cx);
    });
    let mut screen = None;
    let window = cx.update(|cx| {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                point(px(0.), px(0.)),
                size(px(w), px(h)),
            ))),
            ..Default::default()
        };
        cx.open_window(options, |window, cx| {
            let view = cx.new(|cx| JoinScreen::new(fake, window, cx));
            screen = Some(view.clone());
            cx.new(|cx| ui::Root::new(view.into(), window, cx))
        })
        .expect("window")
    });
    Screen {
        screen: screen.unwrap(),
        handle: window.into(),
    }
}

/// Editor tasks run on their own threads: wait for one to reach the screen.
fn wait(cx: &mut TestAppContext, screen: &Screen, until: impl Fn(&JoinScreen) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        cx.run_until_parked();
        if screen.screen.read_with(cx, |s, _| until(s)) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "timed out in {:?}",
            screen.screen.read_with(cx, |s, _| s.phase.clone())
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn draw(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.update(|window, cx| window.draw(cx).clear());
        cx.run_until_parked();
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    draw(cx);
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    draw(cx);
}

fn fake(step_time: Duration) -> Arc<FakeJoinBackend> {
    let mut fake = FakeJoinBackend::sample(format::now_ms());
    fake.step_time = step_time;
    Arc::new(fake)
}

#[gpui::test]
fn conflicts_block_accepting_until_each_has_a_choice(cx: &mut TestAppContext) {
    let fake = fake(Duration::ZERO);
    let screen = open(cx, fake.clone());
    wait(cx, &screen, |s| s.phase == Phase::Review);
    screen.screen.read_with(cx, |s, _| {
        assert_eq!(s.tab, Tab::Conflicts);
        assert_eq!(
            s.model().unwrap().conflicts().len(),
            4,
            "png, level, mesh, game.rs"
        );
    });
    let mut visual = VisualTestContext::from_window(screen.handle, cx);

    // Disabled: nothing happens.
    click(&mut visual, "join-accept");
    screen
        .screen
        .read_with(&visual, |s, _| assert_eq!(s.phase, Phase::Review));

    click(&mut visual, "join-all-newer");
    screen.screen.read_with(&visual, |s, _| {
        assert_eq!(
            s.model().unwrap().totals().unresolved.files,
            1,
            "the deletion"
        );
    });
    click(&mut visual, "join-row-old_prop.mesh");
    click(&mut visual, "join-mine");
    screen
        .screen
        .read_with(&visual, |s, _| assert!(s.model().unwrap().can_accept()));
    click(&mut visual, "join-accept");

    wait(cx, &screen, |s| s.phase == Phase::Done);
    let applied = fake.applied.lock();
    assert_eq!(applied.len(), 1);
    assert!(applied[0].conflicts().next().is_none());
    let action = |path: &str| {
        applied[0]
            .steps
            .iter()
            .find(|s| s.path == path)
            .unwrap()
            .action
    };
    assert_eq!(
        action("assets/level.level"),
        Action::Download,
        "theirs is newer"
    );
    assert_eq!(action("assets/hero.png"), Action::Upload, "mine is newer");
    assert_eq!(action("assets/old_prop.mesh"), Action::Upload, "kept mine");
    assert!(!fake.left.load(Ordering::Acquire));
}

#[gpui::test]
fn text_files_get_a_diff_and_binary_files_do_not(cx: &mut TestAppContext) {
    let screen = open(cx, fake(Duration::ZERO));
    wait(cx, &screen, |s| s.phase == Phase::Review);
    let index = |cx: &mut TestAppContext, path: &str| {
        screen.screen.read_with(cx, |s, _| {
            let model = s.model().unwrap();
            (0..model.len())
                .find(|&i| model.step(i).path == path)
                .unwrap()
        })
    };
    let text = index(cx, "src/game.rs");
    screen.screen.update(cx, |s, cx| s.select(text, cx));
    wait(cx, &screen, |s| matches!(s.detail, Detail::Diff));
    let binary = index(cx, "assets/hero.png");
    screen.screen.update(cx, |s, cx| s.select(binary, cx));
    wait(
        cx,
        &screen,
        |s| matches!(&s.detail, Detail::NoDiff(why) if why.contains("Binary")),
    );
}

#[gpui::test]
fn a_stopped_or_failed_sync_leaves_editing_blocked(cx: &mut TestAppContext) {
    let fake = fake(Duration::from_millis(100));
    let screen = open(cx, fake.clone());
    wait(cx, &screen, |s| s.phase == Phase::Review);
    let accept = |cx: &mut TestAppContext| {
        screen.screen.update(cx, |s, cx| {
            s.choose_all(Some(Choice::Theirs), cx);
            s.accept(cx);
        });
    };
    accept(cx);
    screen.screen.update(cx, |s, cx| s.stop(cx));
    wait(cx, &screen, |s| s.phase == Phase::Review);
    screen.screen.update(cx, |s, _| {
        assert!(s.notice.as_ref().unwrap().contains("stopped"))
    });
    assert!(fake.applied.lock().is_empty());

    *fake.fail_next.lock() = Some("The host went away".to_owned());
    accept(cx);
    wait(cx, &screen, |s| {
        s.phase == Phase::Failed("The host went away".to_owned())
    });

    screen.screen.update(cx, |s, cx| s.leave(cx));
    assert!(fake.left.load(Ordering::Acquire));
}

#[gpui::test]
fn closing_the_screen_before_it_is_done_leaves_the_session(cx: &mut TestAppContext) {
    let fake = fake(Duration::ZERO);
    let screen = open(cx, fake.clone());
    wait(cx, &screen, |s| s.phase == Phase::Review);
    let Screen { screen, handle } = screen;
    drop(screen);
    cx.update_window(handle, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();
    cx.update(|_| {});
    assert!(fake.left.load(Ordering::Acquire));
}

#[gpui::test]
fn the_first_connection_asks_how_to_follow_the_host(cx: &mut TestAppContext) {
    let fake = fake(Duration::ZERO);
    *fake.mode.lock() = None;
    let screen = open(cx, fake.clone());
    wait(cx, &screen, |s| s.phase == Phase::ChooseMode);
    screen.screen.update(cx, |s, _| {
        assert_eq!(s.picked, SyncMode::AuthorityLaw);
    });
    assert!(fake.applied.lock().is_empty());

    screen.screen.update(cx, |s, cx| {
        s.picked = SyncMode::Merge;
        s.confirm_mode(cx);
    });
    wait(cx, &screen, |s| s.phase == Phase::Review);
    assert_eq!(*fake.mode.lock(), Some(SyncMode::Merge));
}

#[gpui::test]
fn authority_is_law_syncs_without_a_conflict_screen(cx: &mut TestAppContext) {
    let fake = fake(Duration::ZERO);
    *fake.mode.lock() = Some(SyncMode::AuthorityLaw);
    let screen = open(cx, fake.clone());
    wait(cx, &screen, |s| s.phase == Phase::Done);
    assert_eq!(fake.applied.lock().len(), 1);
}

#[path = "shots.rs"]
mod shots;
