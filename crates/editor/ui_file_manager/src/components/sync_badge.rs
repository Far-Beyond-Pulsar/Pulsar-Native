//! Drawing a [`Badge`]: the colours of who is working on the file, then an
//! icon for its sync state, with a percentage while it transfers.

use std::path::Path;

use gpui::prelude::*;
use gpui::*;
use ui::{h_flex, tooltip::Tooltip, ActiveTheme as _, Icon, IconName, Sizable as _};

use crate::utils::sync_badge::{describe, Badge, SyncBadge};

/// Editor dots drawn before the rest are counted as `+n`.
const MAX_DOTS: usize = 3;

fn icon_of(sync: SyncBadge, theme: &ui::Theme) -> (IconName, Hsla) {
    match sync {
        SyncBadge::Authority => (IconName::Server, theme.muted_foreground),
        SyncBadge::Synced => (IconName::Check, theme.success),
        SyncBadge::RemoteOnly => (IconName::Globe, theme.muted_foreground),
        SyncBadge::Syncing { upload: true, .. } => (IconName::Upload, theme.info),
        SyncBadge::Syncing { .. } => (IconName::Download, theme.info),
        SyncBadge::Modified => (IconName::EditPencil, theme.warning),
        SyncBadge::Conflict => (IconName::WarningTriangle, theme.danger),
    }
}

/// A status colour lifted (or lowered, on a light theme) until it reads as an
/// icon or text: as themes give them, they are button fills.
pub(crate) fn readable(mut color: Hsla, theme: &ui::Theme) -> Hsla {
    color.l = if theme.mode.is_dark() {
        color.l.max(0.66)
    } else {
        color.l.min(0.38)
    };
    color
}

/// The badge of one row or card. `name` keys its id and test selector.
pub fn sync_badge(badge: &Badge, path: &Path, folder: bool, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let (icon, color) = icon_of(badge.sync, theme);
    let color = readable(color, theme);
    let text = describe(badge, folder);
    let selector = format!(
        "sync-{}",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
    );
    let id = SharedString::from(format!("sync-badge-{}", path.display()));
    let dots = badge.colors.len().min(MAX_DOTS);
    let extra = (badge.people as usize).saturating_sub(dots);
    h_flex()
        .id(id)
        .debug_selector(move || selector)
        .flex_none()
        .items_center()
        .gap_1()
        .children(badge.colors.iter().take(dots).map(|color| {
            div()
                .size(px(8.))
                .flex_none()
                .rounded_full()
                .bg(rgb(*color))
        }))
        .when(extra > 0, |e| {
            e.child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!("+{extra}")),
            )
        })
        .child(Icon::new(icon).xsmall().text_color(color))
        .when_some(
            match badge.sync {
                SyncBadge::Syncing { percent, .. } => Some(percent),
                _ => None,
            },
            |e, percent| {
                e.child(
                    div()
                        .text_xs()
                        .text_color(color)
                        .child(format!("{percent}%")),
                )
            },
        )
        .tooltip(move |window, cx| Tooltip::new(text.clone()).build(window, cx))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use engine_fs::sync_status::{store, Direction, FileEditor, FileState};
    use gpui::{
        point, px, size, AppContext as _, Bounds, Entity, TestAppContext, VisualTestContext,
        WindowBounds, WindowOptions,
    };

    use crate::utils::{sync_badge::SyncBadge, types::ViewMode};
    use crate::FileManagerDrawer;

    /// The tests below drive the process-wide status store: one at a time.
    static STORE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["assets", "scripts"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        for file in [
            "cached.lua",
            "changed.lua",
            "conflict.txt",
            "moving.bin",
            "remote.level",
        ] {
            std::fs::write(dir.path().join(file), file).unwrap();
        }
        dir
    }

    /// A guest's session over the project, one file in each state.
    fn session(root: &Path) {
        let store = store();
        store.begin(root);
        let states: Vec<(PathBuf, FileState)> = [
            ("cached.lua", FileState::Cached),
            ("changed.lua", FileState::Modified),
            ("conflict.txt", FileState::Conflict),
            (
                "moving.bin",
                FileState::Syncing {
                    direction: Direction::Download,
                    done: 40,
                    total: 100,
                },
            ),
            ("remote.level", FileState::RemoteOnly),
            ("assets/a.bin", FileState::RemoteOnly),
            ("scripts/a.lua", FileState::Cached),
        ]
        .into_iter()
        .map(|(path, state)| (root.join(path), state))
        .collect();
        store.set_states(states.iter().map(|(p, s)| (p.as_path(), *s)));
        let editor = |participant, name: &str, color| FileEditor {
            participant,
            name: name.into(),
            color,
        };
        let below = root.join("scripts/a.lua");
        store.set_editors(&below, vec![editor(2, "Bo", 0x30a46c)]);
        store.set_editors(
            &root.join("changed.lua"),
            vec![editor(1, "Ana", 0x3e63dd), editor(2, "Bo", 0x30a46c)],
        );
    }

    fn open(
        cx: &mut TestAppContext,
        root: &Path,
    ) -> (Entity<FileManagerDrawer>, gpui::AnyWindowHandle) {
        cx.update(|cx| {
            cx.set_global(window_manager::WindowManager::new());
            cx.set_global(window_manager::WindowRegistry::new());
            ui::init(cx);
            ui::themes::init(cx);
        });
        let mut drawer = None;
        let window = cx.update(|cx| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(1000.), px(420.)),
                ))),
                ..Default::default()
            };
            cx.open_window(options, |window, cx| {
                let view =
                    cx.new(|cx| FileManagerDrawer::new(Some(root.to_path_buf()), window, cx));
                drawer = Some(view.clone());
                cx.new(|cx| ui::Root::new(view.into(), window, cx))
            })
            .expect("window")
        });
        let drawer = drawer.unwrap();
        cx.update(|cx| {
            drawer.update(cx, |drawer, cx| {
                drawer.selected_folder = Some(root.to_path_buf());
                cx.notify();
            })
        });
        (drawer, window.into())
    }

    fn draw(cx: &mut VisualTestContext) {
        for _ in 0..4 {
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
    }

    /// The folder listing is read by an editor task on another thread.
    fn draw_until(cx: &mut VisualTestContext, selector: &'static str) {
        let started = std::time::Instant::now();
        loop {
            draw(cx);
            if cx.debug_bounds(selector).is_some() {
                return;
            }
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "{selector} never drawn"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[gpui::test]
    fn rows_are_badged_and_repainted_only_when_a_drawn_badge_changes(cx: &mut TestAppContext) {
        let _store = STORE.lock();
        cx.executor().allow_parking();
        let dir = project();
        let root = dir.path().to_path_buf();
        session(&root);
        let (drawer, handle) = open(cx, &root);
        let mut cx = VisualTestContext::from_window(handle, cx);
        draw_until(&mut cx, "sync-changed.lua");
        for selector in [
            "sync-cached.lua",
            "sync-moving.bin",
            "sync-assets",
            "sync-scripts",
        ] {
            assert!(cx.debug_bounds(selector).is_some(), "{selector}");
        }

        // Not every notification of the drawer: it also gets them for what other
        // threads read, and for the imports of tests that run at the same time.
        let repaints = |cx: &VisualTestContext| {
            drawer.read_with(cx, |drawer, _| drawer.sync_badges.repaints())
        };
        let tick = |cx: &mut VisualTestContext| {
            cx.executor().advance_clock(Duration::from_millis(1100));
            cx.run_until_parked();
        };
        tick(&mut cx);
        let before = repaints(&cx);

        // A file in a folder that is not open changes nothing drawn.
        store().set_state(&root.join("deep/er/file.bin"), FileState::Cached);
        tick(&mut cx);
        // The project root's own badge is not in the grid.
        assert_eq!(repaints(&cx), before);

        let changed = root.join("cached.lua");
        let drawn = |cx: &VisualTestContext| {
            drawer.read_with(cx, |drawer, _| drawer.sync_badges.drawn_badge(&changed))
        };
        assert_eq!(drawn(&cx), Some(SyncBadge::Synced));
        store().set_state(&changed, FileState::Conflict);
        tick(&mut cx);
        assert_eq!(drawn(&cx), Some(SyncBadge::Conflict));
        // None when another repaint came first and drew it.
        assert!(repaints(&cx) <= before + 1);

        store().end();
        tick(&mut cx);
        draw(&mut cx);
        // `debug_bounds` keeps old entries, so ask what was last drawn.
        drawer.read_with(&cx, |drawer, _| {
            assert_eq!(drawer.sync_badges.drawn_badges(), 0);
        });
    }

    /// PNGs with real fonts, when `PULSAR_SYNC_SHOTS` names a folder and a GPU
    /// adapter is available.
    #[test]
    fn file_manager_screenshots() {
        let Some(out) = std::env::var_os("PULSAR_SYNC_SHOTS").map(PathBuf::from) else {
            return;
        };
        let _store = STORE.lock();
        let mut cx = TestAppContext::with_real_text_system().with_assets(ui::assets::Assets);
        cx.executor().allow_parking();
        let dir = project();
        let root = dir.path().to_path_buf();
        session(&root);
        let (drawer, handle) = open(&mut cx, &root);
        let headless =
            gpui::headless::HeadlessWindow::attach(handle, &mut cx).expect("a GPU adapter");
        let save = |cx: &mut TestAppContext, name: &str| {
            for _ in 0..3 {
                headless.draw(cx, true);
            }
            let _ = headless.settle(cx);
            let (width, height) = headless.size();
            std::fs::create_dir_all(&out).unwrap();
            image::RgbaImage::from_raw(width, height, headless.presented())
                .expect("frame size")
                .save(out.join(format!("{name}.png")))
                .unwrap();
        };
        {
            let mut visual = VisualTestContext::from_window(handle, &cx);
            draw_until(&mut visual, "sync-changed.lua");
        }
        save(&mut cx, "files-grid");
        cx.update(|cx| {
            drawer.update(cx, |drawer, cx| {
                drawer.view_mode = ViewMode::List;
                cx.notify();
            })
        });
        save(&mut cx, "files-list");
        store().end();
    }
}
