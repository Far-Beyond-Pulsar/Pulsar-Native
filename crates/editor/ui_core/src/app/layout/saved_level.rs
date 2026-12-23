//! The level the primary window's saved layout shows, asked for before the
//! layout is restored: the editor's first level panel opens it, and the restore
//! gives that panel to its tab. Reads the layout file: call it off the UI thread.

use std::path::{Path, PathBuf};

use ui::dock::{PanelInfo, PanelState};

use super::store::{LayoutStore, PRIMARY};

pub(in crate::app) fn saved_level(root: &Path) -> Option<PathBuf> {
    let mut layout = LayoutStore::global().read_slot(root, PRIMARY)?;
    layout.absolutize(root);
    std::iter::once(&layout.dock.center)
        .chain(layout.popouts.iter().map(|popout| &popout.dock))
        .find_map(level_in)
        .map(PathBuf::from)
}

/// The file of the first level editor tab under `state`, the shown tab of a
/// group before its others.
fn level_in(state: &PanelState) -> Option<&str> {
    if state.panel_name == "Level Editor" {
        return state.file();
    }
    let shown = match state.info {
        PanelInfo::Tabs { active_index } => state.children.get(active_index),
        _ => None,
    };
    shown.into_iter().chain(&state.children).find_map(level_in)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(name: &str, file: &str) -> PanelState {
        PanelState {
            panel_name: name.into(),
            ..Default::default()
        }
        .with_file(file)
    }

    fn group(active: usize, children: Vec<PanelState>) -> PanelState {
        PanelState {
            panel_name: "TabPanel".into(),
            info: PanelInfo::tabs(active),
            children,
        }
    }

    #[test]
    fn the_shown_level_tab_wins_over_the_others() {
        let tabs = || {
            vec![
                tab("Editor", "a.rs"),
                tab("Level Editor", "one.level"),
                tab("Level Editor", "two.level"),
            ]
        };
        assert_eq!(level_in(&group(2, tabs())), Some("two.level"));
        // Another kind of tab is shown: the first level.
        assert_eq!(level_in(&group(0, tabs())), Some("one.level"));
        assert_eq!(level_in(&group(0, vec![tab("Editor", "a.rs")])), None);
    }
}
