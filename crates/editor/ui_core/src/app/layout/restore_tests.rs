//! Restoring saved level tabs in a real editor window. A test window never
//! gets a next frame, so its first level panel has not chosen its level when
//! the layout is restored, as in an editor whose plugins were loaded early.

use std::path::{Path, PathBuf};

use gpui::{AppContext as _, Entity, TestAppContext, WindowOptions};
use ui::dock::{DockAreaState, LazyPanel, PanelInfo, PanelState, TabPanel};

use super::format::{layout_path, read_slot, write_slot, SavedWindowLayout, PRIMARY_SLOT};
use crate::app::PulsarApp;

/// A project whose layout holds a tab for each of `levels`, `shown` in front.
fn project(levels: &[&str], shown: usize) -> tempfile::TempDir {
    let project = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project.path().join("scene")).unwrap();
    let mut center = PanelState {
        panel_name: "TabPanel".into(),
        info: PanelInfo::tabs(shown),
        ..Default::default()
    };
    for level in levels {
        std::fs::write(project.path().join(level), "").unwrap();
        let tab = PanelState {
            panel_name: "Level Editor".into(),
            ..Default::default()
        };
        center.add_child(tab.with_file(*level));
    }
    let layout = SavedWindowLayout {
        dock: DockAreaState {
            center,
            ..Default::default()
        },
        ..Default::default()
    };
    write_slot(&layout_path(project.path()), PRIMARY_SLOT, &layout).unwrap();
    project
}

/// The panel's own choice and the restore's both leave out the tab that goes.
#[test]
fn the_level_chosen_is_one_that_keeps_its_tab() {
    let (city, default) = ("scene/city.level", "scene/default.level");
    let project = project(&[city, default], 1);
    let path = layout_path(project.path());
    let mut layout = read_slot(&path, PRIMARY_SLOT).unwrap();
    let mut hidden = layout.dock.center.clone();
    hidden
        .children
        .insert(0, PanelState::default().with_file("x.rs"));
    hidden.info = PanelInfo::tabs(0);
    let mut front = layout.dock.center.clone();
    front.children.truncate(1);
    front.info = PanelInfo::tabs(0);
    layout.dock.center = PanelState {
        panel_name: "StackPanel".into(),
        children: vec![hidden, front],
        info: PanelInfo::stack(vec![], gpui::Axis::Horizontal),
    };
    write_slot(&path, PRIMARY_SLOT, &layout).unwrap();
    // City's tab in the first group goes: the one in front stays.
    assert_eq!(
        super::saved_level(project.path()),
        Some(project.path().join(default))
    );
}

/// One restored tab.
#[derive(Debug, PartialEq)]
struct Tab {
    level: PathBuf,
    /// It is the panel the editor started with.
    first: bool,
    /// It has an editor (a scene and a viewport) already.
    built: bool,
}

/// Open the editor on `root` and wait for the layout.
fn restore(cx: &mut TestAppContext, root: &Path) -> (Vec<Tab>, Option<usize>) {
    let mut opened: Option<(Entity<PulsarApp>, Entity<TabPanel>)> = None;
    let project = root.to_path_buf();
    cx.update(|cx| {
        cx.open_window(WindowOptions::default(), |window, cx| {
            let app = cx.new(|cx| {
                let mut app = PulsarApp::new_internal(Some(project), true, window, cx);
                app.state.shown_welcome_notification = true;
                app
            });
            opened = Some((app.clone(), app.read(cx).state.center_tabs.clone()));
            cx.new(|cx| ui::Root::new(app.into(), window, cx))
        })
        .expect("window")
    });
    let (app, tabs) = opened.unwrap();
    let first = cx.read(|cx| tabs.read(cx).all_panels()[0].view().entity_id());
    // The file is read by an editor task, on another thread.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !cx.read(|cx| app.read(cx).state.layout_ready) {
        assert!(std::time::Instant::now() < deadline, "never restored");
        std::thread::sleep(std::time::Duration::from_millis(5));
        cx.run_until_parked();
    }
    cx.read(|cx| {
        let tabs = tabs.read(cx);
        let restored = tabs.all_panels().into_iter().map(|panel| Tab {
            level: panel.panel_file_path(cx).expect("a level"),
            first: panel.view().entity_id() == first,
            built: panel.view().downcast::<LazyPanel>().is_err(),
        });
        (restored.collect(), tabs.active_tab_index())
    })
}

#[gpui::test]
fn every_saved_level_comes_back_once_and_the_first_panel_takes_the_shown_one(
    cx: &mut TestAppContext,
) {
    let _globals = crate::app::engine_globals();
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    engine_state::EngineContext::new().set_global();
    cx.update(|cx| {
        cx.set_global(window_manager::WindowManager::new());
        cx.set_global(window_manager::WindowRegistry::new());
        ui::init(cx);
        ui::themes::init(cx);
    });
    cx.executor().allow_parking();

    let (city, default) = ("scene/city.level", "scene/default.level");
    let mut wrong = Vec::new();
    for (saved, shown, expected) in [
        (vec![city], 0, vec![city]),
        (vec![city, default], 0, vec![city, default]),
        (vec![default, city], 1, vec![default, city]),
        (vec![default, city], 0, vec![default, city]),
        // Written by an editor that restored a level twice.
        (vec![city, city], 1, vec![city]),
        (vec![default, city, city], 2, vec![default, city]),
    ] {
        let project = project(&saved, shown);
        let (tabs, active) = restore(cx, project.path());
        let front = expected.iter().position(|level| *level == saved[shown]);
        let expected: Vec<Tab> = expected
            .iter()
            .map(|level| Tab {
                level: project.path().join(level),
                first: *level == saved[shown],
                built: *level == saved[shown],
            })
            .collect();
        if tabs != expected || active != front {
            wrong.push(format!(
                "{saved:?}, {shown} shown: {tabs:#?}, {active:?} shown"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
