//! Arranging the panel column of a real level editor.

use gpui::{px, size, AppContext as _, Axis, TestAppContext};
use ui::dock::{DockState, PanelInfo, PanelState};

use super::{default_tree, names_in, tabs_of};
use crate::LevelEditorPanel;

/// The dock's groups, each as the names of its panels.
fn groups(dock: &DockState) -> Vec<Vec<String>> {
    fn walk(node: &PanelState, out: &mut Vec<Vec<String>>) {
        if matches!(node.info, PanelInfo::Tabs { .. }) {
            let mut names = Vec::new();
            names_in(node, &mut names);
            out.push(names.into_iter().map(String::from).collect());
        } else {
            node.children.iter().for_each(|child| walk(child, out));
        }
    }
    let mut out = Vec::new();
    walk(dock.panel(), &mut out);
    out
}

#[gpui::test]
fn a_layout_is_applied_read_back_and_reset(cx: &mut TestAppContext) {
    cx.update(ui::init);
    let mut editor = None;
    let window = cx.open_window(size(px(1600.), px(900.)), |window, cx| {
        let panel = cx.new(|cx| LevelEditorPanel::new(window, cx));
        editor = Some(panel.clone());
        ui::Root::new(panel.into(), window, cx)
    });
    let editor = editor.expect("built with the window");
    cx.run_until_parked();

    let right = |cx: &mut TestAppContext| {
        cx.read(|cx| {
            let workspace = editor.read(cx).workspace.clone().expect("rendered once");
            let dock = workspace.read(cx).dock_area().read(cx).dump(cx).right_dock;
            dock.expect("the panel column")
        })
    };
    let arrange = |cx: &mut TestAppContext, tree: PanelState, width: f32, open: bool| {
        window
            .update(cx, |_, window, cx| {
                editor.update(cx, |editor, cx| {
                    editor.arrange_side_panels(tree, px(width), open, window, cx);
                });
            })
            .expect("the window");
        cx.run_until_parked();
    };

    let start = right(cx);
    assert_eq!(
        groups(&start),
        [
            vec!["hierarchy"],
            vec!["properties", "world_settings", "regions"]
        ]
    );

    // Side by side, with one panel the layout does not name.
    let tree = PanelState {
        panel_name: "StackPanel".into(),
        children: vec![
            tabs_of(&["properties", "hierarchy"]),
            tabs_of(&["world_settings"]),
        ],
        info: PanelInfo::stack(vec![px(200.), px(300.)], Axis::Horizontal),
    };
    arrange(cx, tree, 500.0, true);
    let changed = right(cx);
    assert_eq!(
        groups(&changed),
        [
            vec!["properties", "hierarchy"],
            vec!["world_settings", "regions"]
        ]
    );
    assert_eq!(changed.size(), px(500.0));

    arrange(cx, default_tree(), 400.0, false);
    assert!(!right(cx).is_open());

    // What was read back applies the same.
    arrange(cx, changed.panel().clone(), 500.0, true);
    assert_eq!(groups(&right(cx)), groups(&changed));
    assert_eq!(right(cx).size(), px(500.0));
}
