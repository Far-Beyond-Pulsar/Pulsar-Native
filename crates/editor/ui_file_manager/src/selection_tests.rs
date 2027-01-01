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
    drawer_in(root, picking, cx, |drawer, _| drawer.into())
}

/// A [`drawer`] whose window shows what `content` makes of it. It is drawn in
/// that one window only: two windows of different sizes would write their sizes
/// into the drawer's one resizable state in turn, and never stop redrawing.
fn drawer_in<'a>(
    root: &Path,
    picking: bool,
    cx: &'a mut TestAppContext,
    content: impl FnOnce(Entity<FileManagerDrawer>, &mut gpui::App) -> gpui::AnyView,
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
        ui::Root::new(content(view, cx), window, cx)
    });
    let drawer = built.expect("the drawer");
    drawer.update(cx, |drawer, _| {
        drawer.selected_folder = Some(root.to_path_buf());
        let items = drawer.folder_reader().read_items_for_folder(root);
        drawer.directory_cache = Some((root.to_path_buf(), items.into()));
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
    let mut items = drawer.get_filtered_items().to_vec();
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

/// The list is drawn many times a second, and only a change filters and sorts
/// it again.
#[gpui::test]
fn the_shown_items_are_made_again_only_when_something_changed(cx: &mut TestAppContext) {
    use crate::utils::git_integration::DeletedFileEntry;
    use std::rc::Rc;

    let dir = project();
    let (drawer, cx) = drawer(dir.path(), false, cx);
    drawer.update(cx, |drawer, cx| {
        let mut last = drawer.get_filtered_items();
        let mut made_again = |drawer: &mut FileManagerDrawer| {
            let now = drawer.get_filtered_items();
            assert!(Rc::ptr_eq(&now, &drawer.get_filtered_items()));
            !Rc::ptr_eq(&now, &std::mem::replace(&mut last, now.clone()))
        };
        assert!(!made_again(drawer));
        handlers::handle_select_all(drawer, cx);
        drawer.hovered_drop_folder = Some(dir.path().join("z folder"));
        assert!(!made_again(drawer));

        let changes: [fn(&mut FileManagerDrawer); 8] = [
            |d| d.sort_by = SortBy::Size,
            |d| d.sort_order = SortOrder::Descending,
            |d| d.show_hidden_files = !d.show_hidden_files,
            |d| d.file_filter_query = "t".into(),
            |d| d.type_filter = Some("Nothing".into()),
            |d| d.show_deleted_files = true,
            |d| {
                d.deleted_files = Rc::new([DeletedFileEntry {
                    path: "gone.txt".into(),
                    commit_hash: "1".into(),
                }]);
            },
            |d| {
                let (folder, items) = d.directory_cache.take().unwrap();
                d.directory_cache = Some((folder, items[1..].into()));
            },
        ];
        for (at, change) in changes.into_iter().enumerate() {
            change(drawer);
            assert!(made_again(drawer), "change {at}");
        }
        let items = drawer.get_filtered_items();
        assert!(items.last().is_some_and(|item| item.is_ghost));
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

#[gpui::test]
fn the_type_filter_leaves_folders_and_one_type(cx: &mut TestAppContext) {
    let dir = project();
    std::fs::write(dir.path().join("d.png"), [0u8]).unwrap();
    let (drawer, cx) = drawer(dir.path(), false, cx);
    drawer.update(cx, |drawer, _| {
        drawer.sort_by = SortBy::Name;
        drawer.sort_order = SortOrder::Ascending;
        let png = shown(drawer)
            .into_iter()
            .find(|item| item.name == "c.png")
            .expect("the picture")
            .display_name()
            .to_owned();
        assert!(drawer.shown_types().contains(&png));
        drawer.type_filter = Some(png.clone());
        let items = shown(drawer);
        assert_eq!(items[0].name, "z folder");
        assert!(items[1..].iter().all(|item| item.display_name() == png));
        assert!(names(&items).contains(&"c.png"));
        // The name filter narrows it further.
        drawer.file_filter_query = "d.".into();
        assert_eq!(names(&shown(drawer)), ["d.png"]);
        // A type with no file here stays on offer, so that it can be seen.
        drawer.type_filter = Some("Nothing".into());
        assert!(drawer.shown_types().contains(&"Nothing".to_owned()));
    });
}

#[gpui::test]
fn a_picture_gets_a_thumbnail_and_a_text_file_none(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let cache = tempfile::tempdir().unwrap();
    let picture = dir.path().join("real.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 30, 30, 255]))
        .save(&picture)
        .unwrap();
    let text = dir.path().join("a.txt");
    let (drawer, cx) = drawer(dir.path(), false, cx);
    drawer.update(cx, |drawer, cx| {
        drawer.set_thumbnail_cache_root(cache.path().to_path_buf());
        drawer.ensure_thumbnail(&picture, cx);
        drawer.ensure_thumbnail(&text, cx);
    });
    let give_up = Instant::now() + Duration::from_secs(20);
    while drawer.read_with(cx, |drawer, _| drawer.thumbnails[&picture].is_none()) {
        assert!(Instant::now() < give_up, "no thumbnail");
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    drawer.read_with(cx, |drawer, _| assert!(drawer.thumbnails[&text].is_none()));
}

#[gpui::test]
fn selection_and_order_stay_put_while_thumbnails_and_new_files_arrive(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let dir = project();
    let cache = tempfile::tempdir().unwrap();
    let picture = dir.path().join("c.png");
    image::RgbaImage::from_pixel(8, 8, image::Rgba([200, 30, 30, 255]))
        .save(&picture)
        .unwrap();
    let (drawer, cx) = drawer(dir.path(), false, cx);
    drawer.update(cx, |drawer, cx| {
        drawer.sort_by = SortBy::Name;
        drawer.sort_order = SortOrder::Ascending;
        let items = shown(drawer);
        let plain = Modifiers::default();
        let ctrl = Modifiers {
            control: true,
            ..Default::default()
        };
        handlers::handle_item_click(drawer, &items[1], &plain, cx);
        handlers::handle_item_click(drawer, &items[3], &ctrl, cx);
        drawer.set_thumbnail_cache_root(cache.path().to_path_buf());
        drawer.ensure_thumbnail(&picture, cx);
    });
    let give_up = Instant::now() + Duration::from_secs(20);
    while drawer.read_with(cx, |drawer, _| drawer.thumbnails[&picture].is_none()) {
        assert!(Instant::now() < give_up, "no thumbnail");
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    drawer.update(cx, |drawer, _| {
        assert_eq!(selected(drawer), ["a.txt", "c.png"]);
        assert_eq!(
            names(&shown(drawer)),
            ["z folder", "a.txt", "b.txt", "c.png"]
        );
    });

    // Something else writes into the folder and the listing is read again.
    std::fs::write(dir.path().join("aa.txt"), [0u8]).unwrap();
    let give_up = Instant::now() + Duration::from_secs(20);
    // As a render does: ask for the listing, which is read again once the
    // watcher has seen the file. Nothing refreshes by hand.
    while drawer.update(cx, |drawer, cx| {
        drawer.request_folder_listing(dir.path(), cx);
        shown(drawer).len() < 5
    }) {
        assert!(Instant::now() < give_up, "the new file was never listed");
        std::thread::sleep(Duration::from_millis(5));
        cx.run_until_parked();
    }
    drawer.update(cx, |drawer, _| {
        assert_eq!(selected(drawer), ["a.txt", "c.png"]);
        assert_eq!(
            names(&shown(drawer)),
            ["z folder", "a.txt", "aa.txt", "b.txt", "c.png"]
        );
    });
}

#[gpui::test]
fn open_in_the_menu_of_an_item_opens_it(cx: &mut TestAppContext) {
    use std::{cell::RefCell, rc::Rc};

    let dir = project();
    let (drawer, cx) = drawer(dir.path(), false, cx);
    let opened = Rc::new(RefCell::new(Vec::new()));
    let seen = opened.clone();
    let _events = cx.update(|_, cx| {
        cx.subscribe(&drawer, move |_, event: &crate::FileSelected, _| {
            seen.borrow_mut().push(event.path.clone())
        })
    });
    let folder = dir.path().join("z folder");
    for item in [dir.path().join("a.txt"), folder.clone()] {
        let open = crate::utils::actions::OpenItem {
            item_path: item.to_string_lossy().into_owned(),
        };
        drawer.update(cx, |drawer, cx| {
            handlers::handle_open_item(drawer, &open, cx)
        });
    }
    assert_eq!(*opened.borrow(), [dir.path().join("a.txt")]);
    drawer.read_with(cx, |drawer, _| {
        assert_eq!(drawer.selected_folder.as_ref(), Some(&folder))
    });
}

/// The drawer beside a source of asset drags, which stands for a panel such as
/// the level viewport: 200 px wide, on the left.
struct BesideAPanel {
    drawer: Entity<FileManagerDrawer>,
}

impl gpui::Render for BesideAPanel {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        use gpui::prelude::*;
        let payload = plugin_editor_api::AssetPayload::from_path(Path::new("b.txt"));
        gpui::div()
            .size_full()
            .flex()
            .flex_row()
            .child(
                gpui::div()
                    .id("panel")
                    .w(gpui::px(200.))
                    .h_full()
                    .on_drag(payload, |_, _, _, cx| cx.new(|_| gpui::Empty)),
            )
            .child(gpui::div().flex_1().h_full().child(self.drawer.clone()))
    }
}

#[gpui::test]
fn a_drag_outside_the_drawer_changes_nothing_in_it(cx: &mut TestAppContext) {
    let dir = project();
    let (drawer, cx) = drawer_in(dir.path(), false, cx, |drawer, cx| {
        cx.new(|_| BesideAPanel { drawer }).into()
    });
    let folder = dir.path().join("z folder");
    drawer.update(cx, |drawer, cx| {
        drawer.selected_folder = Some(folder.clone());
        cx.notify();
    });
    cx.run_until_parked();

    let at = |x: f32, y: f32| gpui::point(gpui::px(x), gpui::px(y));
    let hold = |cx: &mut VisualTestContext, to| {
        cx.simulate_mouse_move(to, gpui::MouseButton::Left, Modifiers::default());
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    };
    cx.simulate_mouse_down(at(50., 50.), gpui::MouseButton::Left, Modifiers::default());
    hold(cx, at(80., 80.));
    hold(cx, at(100., 300.));
    assert!(cx.update(|_, cx| cx.has_active_drag()), "the drag started");
    drawer.update(cx, |drawer, _| {
        assert!(!drawer.show_drop_hint);
        assert_eq!(drawer.breadcrumb_hover_path, None);
        assert_eq!(drawer.selected_folder.as_ref(), Some(&folder));
    });

    // Over the folder's contents the drawer offers the drop, and takes the
    // offer back when the drag leaves.
    let size = cx.update(|window, _| window.viewport_size());
    hold(
        cx,
        at(f32::from(size.width) - 100., f32::from(size.height) / 2.),
    );
    drawer.update(cx, |drawer, _| assert!(drawer.show_drop_hint));
    hold(cx, at(100., 300.));
    drawer.update(cx, |drawer, _| {
        assert!(!drawer.show_drop_hint);
        assert_eq!(drawer.selected_folder.as_ref(), Some(&folder));
    });
}
