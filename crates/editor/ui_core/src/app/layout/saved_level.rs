//! The level the primary window's saved layout shows, asked for before the
//! layout is restored: the editor's first level panel opens it, and the restore
//! gives that panel to its tab. Reads the layout file: call it off the UI thread.

use std::path::{Path, PathBuf};

use ui::dock::{PanelInfo, PanelState};

use super::format::SavedWindowLayout;
use super::store::{LayoutStore, PRIMARY};

pub(in crate::app) fn saved_level(root: &Path) -> Option<PathBuf> {
    shown_level(&read_layout(root, PRIMARY)?, is_there)
}

/// The layout saved in `slot` with its paths absolute and one tab per file. The
/// restore and [`saved_level`] both start from it, so they agree on the level.
pub(super) fn read_layout(root: &Path, slot: u32) -> Option<SavedWindowLayout> {
    let mut layout = LayoutStore::global().read_slot(root, slot)?;
    layout.absolutize(root);
    layout.drop_repeated_files();
    Some(layout)
}

/// Whether a saved level can be opened. Asks the file system.
pub(super) fn is_there(level: &Path) -> bool {
    engine_fs::virtual_fs::is_file(level)
}

/// The level `layout` ([`read_layout`]) shows in the window itself, of those
/// that are `there`. A pop-out builds its own editors, so its level is not one
/// for the window's first panel.
pub(super) fn shown_level(
    layout: &SavedWindowLayout,
    there: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    level_in(&layout.dock.center, &there).map(PathBuf::from)
}

/// The file of the first level editor tab under `state` whose level is `there`,
/// the shown tab of a group before its others.
fn level_in<'a>(state: &'a PanelState, there: &dyn Fn(&Path) -> bool) -> Option<&'a str> {
    if state.panel_name == "Level Editor" {
        return state.file().filter(|file| there(Path::new(file)));
    }
    let shown = match state.info {
        PanelInfo::Tabs { active_index } => state.children.get(active_index),
        _ => None,
    };
    shown
        .into_iter()
        .chain(&state.children)
        .find_map(|child| level_in(child, there))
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
        let all = |_: &Path| true;
        assert_eq!(level_in(&group(2, tabs()), &all), Some("two.level"));
        // Another kind of tab is shown: the first level.
        assert_eq!(level_in(&group(0, tabs()), &all), Some("one.level"));
        let code = group(0, vec![tab("Editor", "a.rs")]);
        assert_eq!(level_in(&code, &all), None);
        // The shown level was deleted: another saved one, not one that has no tab.
        let one = |level: &Path| level == Path::new("one.level");
        assert_eq!(level_in(&group(2, tabs()), &one), Some("one.level"));
    }
}
