//! Headless measurement of the hierarchy tree (`HierarchicalTreeView`'s panel
//! layout) while its panel is resized and scrolled: the persistent
//! `gpui::list` the level editor's outliner uses
//! ([`ui::HierarchyListState`]) against the per-render virtual list other
//! panels still use.
//!
//! ```text
//! cargo test -p ui_level_editor --lib hierarchy_resize_report -- --ignored --nocapture --test-threads=1
//! ```

use super::super::properties::perf_tests::RENDER_LOCK;
use gpui::{
    div, px, render_stats, size, AppContext as _, Context, IntoElement, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window,
};
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui::{
    HierarchicalTreeView, HierarchyConfig, HierarchyItem, HierarchyLayout, HierarchyListState,
};

#[derive(Clone)]
struct Node {
    id: usize,
    children: Vec<usize>,
}

#[derive(Clone)]
struct Payload;

impl Render for Payload {
    fn render(&mut self, _w: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl HierarchyItem for Node {
    type Id = usize;
    type DragPayload = Payload;

    fn id(&self) -> usize {
        self.id
    }
    fn name(&self) -> String {
        format!("Object {}", self.id)
    }
    fn icon(&self) -> ui::IconName {
        ui::IconName::Box
    }
    fn icon_color<V: Render>(&self, cx: &Context<V>) -> gpui::Hsla {
        use ui::ActiveTheme as _;
        cx.theme().foreground
    }
    fn children_ids(&self) -> Vec<usize> {
        self.children.clone()
    }
    fn is_selected(&self) -> bool {
        false
    }
    fn create_drag_payload(&self) -> Payload {
        Payload
    }
    fn drag_drop_id(&self) -> String {
        self.id.to_string()
    }
}

struct Host {
    nodes: Vec<Node>,
    roots: Vec<usize>,
    list_state: Option<HierarchyListState<usize>>,
    /// The tree never changes here, so its content key never does.
    content_key: u64,
    renders: usize,
}

impl Render for Host {
    fn render(&mut self, _w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.renders += 1;
        let clone_scope = render_stats::scope("test host: clone items");
        let items = self.nodes.clone();
        drop(clone_scope);
        let config = HierarchyConfig {
            items: items.into(),
            root_ids: self.roots.clone().into(),
            layout: HierarchyLayout::Panel,
            title: Some("Hierarchy".into()),
            header_buttons: Vec::new(),
            root_drop_zone: None,
            widget_title: None,
            widget_icon: None,
            widget_add_button: None,
            empty_message: String::new(),
            disable_nesting: false,
            // Every group open: the flattened tree holds every object.
            is_expanded: Arc::new(|_| true),
            on_toggle_expand: Arc::new(|_, _, _| {}),
            on_select: Arc::new(|_, _, _| {}),
            on_drop: Arc::new(|_, _, _, _, _| {}),
        };
        let view = HierarchicalTreeView::new(config);
        let view = match &self.list_state {
            Some(state) => view.with_list_state(state.clone(), self.content_key),
            None => view,
        };
        div().size_full().child(view.render(cx))
    }
}

/// 250 groups of 20 objects: 5,250 rows.
fn tree() -> (Vec<Node>, Vec<usize>) {
    let mut nodes = Vec::new();
    let mut roots = Vec::new();
    for g in 0..250 {
        let group = nodes.len();
        roots.push(group);
        nodes.push(Node {
            id: group,
            children: (1..=20).map(|c| group + c).collect(),
        });
        for c in 1..=20 {
            nodes.push(Node {
                id: group + c,
                children: Vec::new(),
            });
        }
        let _ = g;
    }
    (nodes, roots)
}

fn run(cx: &mut TestAppContext, persistent: bool) {
    cx.update(ui::init);
    let (nodes, roots) = tree();
    let window = cx.open_window(size(px(320.), px(700.)), |_window, _cx| Host {
        nodes,
        roots,
        list_state: persistent.then(HierarchyListState::new),
        content_key: 1,
        renders: 0,
    });
    let host = window.root(cx).unwrap();
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    let draw = |vcx: &mut VisualTestContext| {
        vcx.update(|w, c| {
            w.draw(c).clear();
        })
    };
    for _ in 0..4 {
        host.update(&mut vcx, |_, cx| cx.notify());
        draw(&mut vcx);
    }

    render_stats::set_force_enabled(true);
    render_stats::reset();
    let frames = 60;
    let mut wall = Duration::ZERO;
    for step in 0..frames {
        let w = 260. + 4. * ((step % 60) as f32 - 30.).abs();
        let start = Instant::now();
        vcx.simulate_resize(size(px(w), px(700.)));
        vcx.run_until_parked();
        draw(&mut vcx);
        wall += start.elapsed();
    }
    let s = render_stats::snapshot();
    let per = |name: &str| s.counters.get(name).copied().unwrap_or(0) as f64 / frames as f64;
    let ms = |name: &str| {
        s.timers
            .get(name)
            .map(|t| t.total.as_secs_f64() * 1e3 / frames as f64)
            .unwrap_or(0.0)
    };
    eprintln!(
        "{}: resize mean wall {:.2} ms/step | layout {:.2} prepaint {:.2} paint {:.2} ms | element nodes {:.0} | list rows built {:.1} visible + {:.1} measure-only",
        if persistent { "gpui::list (persistent)" } else { "v_virtual_list (per render)" },
        wall.as_secs_f64() * 1e3 / frames as f64,
        ms("frame: layout"),
        ms("frame: prepaint"),
        ms("frame: paint"),
        per("frame: element tree nodes"),
        per("list: item built (visible)"),
        per("list: item built (measure only)"),
    );
    for name in [
        "test host: clone items",
        "hierarchy tree: flatten",
        "hierarchy tree: list sync",
        "frame: render",
        "taffy: compute layout",
    ] {
        eprintln!("  {name:<28} {:.2} ms/step", ms(name));
    }
    render_stats::set_force_enabled(false);
    let renders = host.read_with(&vcx, |h, _| h.renders);
    eprintln!("  host renders in total: {renders}");
}

#[gpui::test]
#[ignore = "manual measurement; see module docs"]
fn hierarchy_resize_report(cx: &mut TestAppContext) {
    let _lock = RENDER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    run(cx, false);
    run(cx, true);
}

/// The outliner's list keeps its scroll position across renders (the
/// per-render virtual list it replaced reset to the top on every render, so
/// the panel could not be scrolled).
#[gpui::test]
fn hierarchy_list_keeps_its_scroll_across_renders(cx: &mut TestAppContext) {
    let _lock = RENDER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cx.update(ui::init);
    let (nodes, roots) = tree();
    let state = HierarchyListState::new();
    let window = cx.open_window(size(px(320.), px(700.)), |_window, _cx| Host {
        nodes,
        roots,
        list_state: Some(state.clone()),
        content_key: 1,
        renders: 0,
    });
    let host = window.root(cx).unwrap();
    let mut vcx = VisualTestContext::from_window(window.into(), cx);
    vcx.update(|w, c| {
        w.draw(c).clear();
    });
    assert_eq!(state.row_count(), 250 * 21);
    state.scroll_by(px(2_000.));
    for _ in 0..3 {
        host.update(&mut vcx, |_, cx| cx.notify());
        vcx.update(|w, c| {
            w.draw(c).clear();
        });
    }
    let top = state.first_visible_row();
    assert!(top > 0, "the scroll position was lost on re-render");
}

/// `folders` folders of `each` objects, and the ids of the first folder and
/// of an object in it.
fn level(folders: usize, each: usize) -> (crate::state::LevelEditorState, String, String) {
    use crate::scene_edit::objects::{add_folder, add_object};
    let state = crate::state::LevelEditorState::new();
    let mut first = None;
    {
        let mut world = state.scene.world_mut();
        for f in 0..folders {
            let folder = add_folder(&mut world, &format!("Folder {f}"), None);
            for o in 0..each {
                let data = crate::scene_edit::SceneObjectData {
                    id: String::new(),
                    name: format!("Object {f}.{o}"),
                    object_type: crate::scene_edit::ObjectType::Empty,
                    transform: Default::default(),
                    visible: true,
                    locked: false,
                    parent: None,
                    children: vec![],
                    scene_path: String::new(),
                    props: Default::default(),
                    component_instances: None,
                };
                let id = add_object(&mut world, data, Some(folder.clone()));
                first.get_or_insert((folder.clone(), id));
            }
        }
    }
    let (folder, object) = first.unwrap();
    (state, folder, object)
}

/// What one edit, and typing in the search field, costs the panel, from the
/// poll to the drawn frame, in a
/// level whose folders are closed but for the first and in one where all are
/// open.
///
/// ```text
/// cargo test -p ui_level_editor --lib hierarchy_edit_report -- --ignored --nocapture --test-threads=1
/// ```
#[gpui::test]
#[ignore = "manual measurement; see above"]
fn hierarchy_edit_report(cx: &mut TestAppContext) {
    use crate::scene_edit::objects;
    use engine_backend::scene::SceneWorldExt as _;
    let _lock = RENDER_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    cx.update(ui::init);
    for (folders, all_open) in [(10, false), (200, false), (500, false), (200, true)] {
        let (mut state, folder, object) = level(folders, 100);
        let mut open = vec![folder.clone()];
        if all_open {
            let world = state.scene.world();
            let roots = world.children_of(None).into_iter();
            open.extend(roots.filter_map(|it| world.stable_id_of(it).map(str::to_string)));
        }
        state.hierarchy.expanded_objects.extend(open);
        let state = Arc::new(parking_lot::RwLock::new(state));
        let shared = state.clone();
        let mut panel = None;
        // Under a `Root`, as in the editor: the search field reads it.
        let window = cx.open_window(size(px(320.), px(700.)), |window, cx| {
            let view = cx.new(|cx| super::HierarchyPanelWrapper::new(shared, None, window, cx));
            panel = Some(view.clone());
            ui::Root::new(view.into(), window, cx)
        });
        let panel = panel.unwrap();
        let mut vcx = VisualTestContext::from_window(window.into(), cx);
        vcx.run_until_parked();
        let mut other = false;
        let mut edit = |name: &str, edit: &dyn Fn(&mut pulsar_scenedb::World, bool)| {
            let mut times = Vec::new();
            for _ in 0..9 {
                other = !other;
                edit(&mut state.read().scene.world_mut(), other);
                let start = Instant::now();
                panel.update(&mut vcx, |panel, cx| {
                    assert!(panel.hierarchy.poll_changes(&state.read()), "{name}");
                    cx.notify();
                });
                vcx.update(|w, c| w.draw(c).clear());
                times.push(start.elapsed());
            }
            times.sort();
            eprintln!(
                "{:>6} objects{}, {name:<9} {:>7.2} ms",
                folders * 101,
                if all_open { ", all open" } else { "" },
                times[times.len() / 2].as_secs_f64() * 1e3
            );
        };
        edit("select", &|world, other| {
            let id = if other { &object } else { &folder };
            objects::select_objects(world, std::slice::from_ref(id));
        });
        edit("rename", &|world, other| {
            let name = if other { "one" } else { "two" };
            objects::set_name(world, &object, name.into());
        });
        edit("add", &|world, _| {
            objects::add_folder(world, "new", Some(folder.clone()));
        });
        edit("reparent", &|world, other| {
            let entity = world.entity_for(&object).unwrap();
            let folder = world.entity_for(&folder);
            world.reparent(entity, folder.filter(|_| other)).unwrap();
        });
        // Typing in the search field, by name: the first letter reads every
        // name, the next narrows what it found.
        let mut times = Vec::new();
        for _ in 0..9 {
            for text in ["obj", "object 4", ""] {
                let start = Instant::now();
                panel.update(&mut vcx, |panel, cx| {
                    panel.hierarchy.set_search(text.into());
                    panel.hierarchy.poll_changes(&state.read());
                    cx.notify();
                });
                vcx.update(|w, c| w.draw(c).clear());
                times.push((text, start.elapsed()));
            }
        }
        for text in ["obj", "object 4", ""] {
            let mut of: Vec<_> = times.iter().filter(|(t, _)| *t == text).collect();
            of.sort_by_key(|(_, time)| *time);
            eprintln!(
                "{:>6} objects{}, search {text:?} {:>7.2} ms",
                folders * 101,
                if all_open { ", all open" } else { "" },
                of[of.len() / 2].1.as_secs_f64() * 1e3
            );
        }
    }
}
