//! Selecting, filtering, sorting and dragging in the files drawer.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine_fs::picker::{Options, Scope, Selection};
use gpui::{AppContext as _, Entity, Modifiers, TestAppContext, VisualTestContext};
use ui::input::InputState;
use ui::ContextModal as _;

use crate::components::FileManagerDrawer;
use crate::handlers;
use crate::picker::PickerMode;
use crate::utils::types::{FileItem, SortBy, SortOrder};

/// A drawer listing `root`, in a window; in a picker when `picking`.
fn drawer<'a>(
    root: &Path,
    picking: bool,
    cx: &'a mut TestAppContext,
) -> (Entity<FileManagerDrawer>, &'a mut VisualTestContext) {
    cx.update(|cx| {
        cx.set_global(window_manager::WindowManager::new());
        cx.set_global(window_manager::WindowRegistry::new());
        ui::init(cx);
        ui::themes::init(cx);
    });
    let mut built = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        let view = cx.new(|cx| {
            let picker = picking.then(|| {
                let address = cx.new(|cx| InputState::new(window, cx));
                let options = Options::new(Scope::Unsandboxed, Selection::Folders);
                PickerMode::new(options, Box::new(|_| {}), address)
            });
            FileManagerDrawer::new_in_mode(Some(root.to_path_buf()), picker, window, cx)
        });
        built = Some(view.clone());
        ui::Root::new(view.into(), window, cx)
    });
    let drawer = built.expect("the drawer");
    drawer.update(cx, |drawer, _| {
        drawer.selected_folder = Some(root.to_path_buf());
        let items = drawer
            .folder_reader()
            .read_items_for_folder(&root.to_path_buf());
        drawer.directory_cache = Some((root.to_path_buf(), items));
    });
    (drawer, cx)
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in [("b.txt", 3), ("a.txt", 9), ("c.png", 6)] {
        std::fs::write(dir.path().join(name), vec![0u8; bytes]).unwrap();
    }
    std::fs::create_dir(dir.path().join("z folder")).unwrap();
    dir
}

/// The names shown, without the project's own data folder.
fn shown(drawer: &mut FileManagerDrawer) -> Vec<FileItem> {
    let mut items = drawer.get_filtered_items();
    items.retain(|item| item.name != ".pulsar");
    items
}

fn names(items: &[FileItem]) -> Vec<&str> {
    items.iter().map(|item| item.name.as_str()).collect()
}

fn selected(drawer: &FileManagerDrawer) -> Vec<String> {
    let mut names: Vec<String> = drawer
        .selected_items
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[gpui::test]
fn folders_come_first_and_the_name_filter_and_sort_hold(cx: &mut TestAppContext) {
    let dir = project();
    let (drawer, cx) = drawer(dir.path(), false, cx);
    drawer.update(cx, |drawer, _| {
        drawer.sort_by = SortBy::Name;
        drawer.sort_order = SortOrder::Ascending;
        assert_eq!(
            names(&shown(drawer)),
            ["z folder", "a.txt", "b.txt", "c.png"]
        );
        drawer.sort_order = SortOrder::Descending;
        assert_eq!(
            names(&shown(drawer)),
            ["z folder", "c.png", "b.txt", "a.txt"]
        );
        drawer.sort_by = SortBy::Size;
        drawer.sort_order = SortOrder::Ascending;
        assert_eq!(
            names(&shown(drawer)),
            ["z folder", "b.txt", "c.png", "a.txt"]
        );
        drawer.file_filter_query = ".TXT".into();
        assert_eq!(names(&shown(drawer)), ["b.txt", "a.txt"]);
    });
}

#[gpui::test]
fn clicks_select_one_a_range_and_one_more(cx: &mut TestAppContext) {
    let dir = project();
    let (drawer, cx) = drawer(dir.path(), false, cx);
    drawer.update(cx, |drawer, cx| {
        drawer.sort_by = SortBy::Name;
        drawer.sort_order = SortOrder::Ascending;
        let items = shown(drawer);
        let plain = Modifiers::default();
        let shift = Modifiers {
            shift: true,
            ..Default::default()
        };
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        handlers::handle_item_click(drawer, &items[1], &plain, cx);
        assert_eq!(selected(drawer), ["a.txt"]);
        handlers::handle_item_click(drawer, &items[3], &shift, cx);
        assert_eq!(selected(drawer), ["a.txt", "b.txt", "c.png"]);
        handlers::handle_item_click(drawer, &items[2], &ctrl, cx);
        assert_eq!(selected(drawer), ["a.txt", "c.png"]);
        handlers::handle_item_click(drawer, &items[0], &ctrl, cx);
        assert_eq!(selected(drawer), ["a.txt", "c.png", "z folder"]);
        handlers::handle_item_click(drawer, &items[2], &plain, cx);
        assert_eq!(selected(drawer), ["b.txt"]);
        drawer.file_filter_query = "txt".into();
        handlers::handle_select_all(drawer, cx);
        assert_eq!(selected(drawer), ["a.txt", "b.txt"]);
    });
}

#[gpui::test]
fn select_all_in_a_picker_leaves_what_cannot_be_picked(cx: &mut TestAppContext) {
    let dir = project();
    let (drawer, cx) = drawer(dir.path(), true, cx);
    drawer.update(cx, |drawer, cx| {
        handlers::handle_select_all(drawer, cx);
        // Nothing is known to be pickable yet.
        assert_eq!(selected(drawer), Vec::<String>::new());
    });
}

#[gpui::test]
fn a_dragged_file_moves_into_a_folder_and_a_folder_not_into_itself(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let root: PathBuf = dir.path().to_path_buf();
    let (drawer, cx) = drawer(&root, false, cx);
    let folder = root.join("z folder");
    drawer.update_in(cx, |drawer, window, cx| {
        drawer.handle_drop_on_folder_new(&folder, std::slice::from_ref(&folder), window, cx);
        let file = root.join("a.txt");
        drawer.handle_drop_on_folder_new(&folder, &[file], window, cx);
    });
    let moved = folder.join("a.txt");
    let give_up = Instant::now() + Duration::from_secs(20);
    while !moved.exists() {
        assert!(Instant::now() < give_up, "never moved");
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    assert!(!root.join("a.txt").exists());
    assert!(folder.exists() && !folder.join("z folder").exists());
    // The notice of the move closes and is let go of.
    cx.update(|window, cx| window.clear_notifications(cx));
    cx.executor().advance_clock(Duration::from_secs(30));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear());
    cx.run_until_parked();
}
