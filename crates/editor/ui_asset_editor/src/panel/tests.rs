//! The layouts the editors ask for, read back from the dock itself.

use std::sync::Arc;

use gpui::{
    div, px, AppContext as _, Axis, Context, Entity, FocusHandle, IntoElement, Render,
    TestAppContext, Window,
};
use ui::dock::{DockAreaState, PanelInfo, PanelState, PanelView};
use ui::workspace::Workspace;

use super::{build_workspace, dock_panel, Dock, Layout};

macro_rules! test_panel {
    ($ty:ident, $name:expr) => {
        struct $ty {
            focus_handle: FocusHandle,
        }

        dock_panel!($ty, $name, "Title");

        impl Render for $ty {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }

        impl $ty {
            fn view<V>(cx: &mut Context<V>) -> Arc<dyn PanelView> {
                Arc::new(cx.new(|cx| Self {
                    focus_handle: cx.focus_handle(),
                }))
            }
        }
    };
}

test_panel!(One, "test-one");
test_panel!(Two, "test-two");
test_panel!(Three, "test-three");

struct Host {
    workspace: Entity<Workspace>,
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        self.workspace.clone()
    }
}

/// The state of a workspace with One in its centre and the dock `bottom`.
fn laid_out(
    cx: &mut TestAppContext,
    bottom: impl FnOnce(&mut Context<Host>) -> Dock,
) -> DockAreaState {
    cx.update(ui::init);
    let (host, cx) = cx.add_window_view(|window, cx| {
        let layout = Layout {
            center: vec![One::view(cx)],
            left: None,
            right: None,
            bottom: Some(bottom(cx)),
        };
        Host {
            workspace: build_workspace("test-workspace", 9_999, layout, window, cx),
        }
    });
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
    host.read_with(cx, |host, cx| {
        host.workspace.read(cx).dock_area().read(cx).dump(cx)
    })
}

/// The names of the panels in each group of tabs of a dock.
fn groups(dock: &PanelState) -> Vec<Vec<&str>> {
    match &dock.info {
        PanelInfo::Stack { .. } => dock.children.iter().map(tab_names).collect(),
        _ => vec![tab_names(dock)],
    }
}

fn tab_names(tabs: &PanelState) -> Vec<&str> {
    tabs.children
        .iter()
        .map(|p| p.panel_name.as_str())
        .collect()
}

#[gpui::test]
fn a_new_dock_is_one_group_of_tabs(cx: &mut TestAppContext) {
    let state = laid_out(cx, |cx| {
        Dock::new(220.0, vec![Two::view(cx), Three::view(cx)])
    });
    assert_eq!(groups(&state.center), [["test-one"]]);
    assert!(state.left_dock.is_none() && state.right_dock.is_none());
    let bottom = state.bottom_dock.unwrap();
    assert_eq!(bottom.size(), px(220.0));
    assert!(bottom.is_open());
    assert_eq!(groups(bottom.panel()), [["test-two", "test-three"]]);
}

#[gpui::test]
fn side_by_side_gives_each_panel_a_group(cx: &mut TestAppContext) {
    let state = laid_out(cx, |cx| {
        Dock::side_by_side(220.0, vec![Two::view(cx), Three::view(cx)])
    });
    let bottom = state.bottom_dock.unwrap();
    assert_eq!(groups(bottom.panel()), [["test-two"], ["test-three"]]);
    assert_eq!(axis(bottom.panel()), Axis::Horizontal);
    // Without shares the groups are equally wide.
    let sizes = sizes(bottom.panel());
    assert_eq!(sizes.len(), 2);
    assert!((sizes[0] - sizes[1]).abs() <= 1.0, "{sizes:?}");
}

#[gpui::test]
fn stacked_groups_lie_top_to_bottom(cx: &mut TestAppContext) {
    let state = laid_out(cx, |cx| {
        Dock::stacked(220.0, vec![vec![Two::view(cx)], vec![Three::view(cx)]])
    });
    let bottom = state.bottom_dock.unwrap();
    assert_eq!(groups(bottom.panel()), [["test-two"], ["test-three"]]);
    assert_eq!(axis(bottom.panel()), Axis::Vertical);
}

#[gpui::test]
fn shares_say_how_wide_the_groups_start(cx: &mut TestAppContext) {
    let state = laid_out(cx, |cx| {
        Dock::grouped(220.0, vec![vec![Two::view(cx)], vec![Three::view(cx)]])
            .shares(vec![600.0, 200.0])
    });
    let sizes = sizes(state.bottom_dock.unwrap().panel());
    assert_eq!(sizes.len(), 2);
    assert!(sizes[0] > sizes[1] * 1.5, "{sizes:?}");
}

fn axis(dock: &PanelState) -> Axis {
    match dock.info {
        PanelInfo::Stack { axis: 0, .. } => Axis::Horizontal,
        PanelInfo::Stack { .. } => Axis::Vertical,
        _ => panic!("the dock is one group"),
    }
}

fn sizes(dock: &PanelState) -> Vec<f32> {
    match &dock.info {
        PanelInfo::Stack { sizes, .. } => sizes.iter().map(|s| f32::from(*s)).collect(),
        _ => panic!("the dock is one group"),
    }
}
