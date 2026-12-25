//! The same file in two tabs of one saved tree. The editor opens a file once
//! per tree, but a damaged file, or one an earlier version wrote, can name it
//! twice: it would come back as two editors of one file (for a level, two
//! scenes and two viewports).

use std::collections::HashMap;
use std::path::PathBuf;

use ui::dock::{PanelInfo, PanelState};

/// What a tab is rebuilt from, if that is its file alone.
type Key = (String, PathBuf);

fn key(tab: &PanelState) -> Option<Key> {
    let file_only = tab.owner().is_none() && tab.restore_key().is_none() && !tab.is_ephemeral();
    let file = tab.file().filter(|_| file_only)?;
    Some((tab.panel_name.clone(), PathBuf::from(file)))
}

/// Leave each file one tab in `tree`: the first that is in front of its group,
/// else the first.
pub(super) fn drop_repeats(tree: &mut PanelState) {
    let mut kept = HashMap::new();
    choose(tree, &mut 0, &mut kept);
    remove(tree, &mut 0, &kept);
}

fn shown(group: &PanelState) -> Option<usize> {
    match group.info {
        PanelInfo::Tabs { active_index } => Some(active_index),
        _ => None,
    }
}

/// Note which tab of each file stays: its number in tree order, and whether it
/// is in front.
fn choose(tree: &PanelState, number: &mut usize, kept: &mut HashMap<Key, (usize, bool)>) {
    let shown = shown(tree);
    for (ix, child) in tree.children.iter().enumerate() {
        *number += 1;
        if let Some(key) = key(child) {
            let this = (*number, shown == Some(ix));
            let best = kept.entry(key).or_insert(this);
            if this.1 && !best.1 {
                *best = this;
            }
        }
        choose(child, number, kept);
    }
}

fn remove(tree: &mut PanelState, number: &mut usize, kept: &HashMap<Key, (usize, bool)>) {
    let shown = shown(tree);
    let mut front = 0;
    let mut children = Vec::with_capacity(tree.children.len());
    for (ix, mut child) in std::mem::take(&mut tree.children).into_iter().enumerate() {
        *number += 1;
        let stays = key(&child)
            .and_then(|key| kept.get(&key))
            .is_none_or(|(keep, _)| keep == number);
        if stays && shown == Some(ix) {
            front = children.len();
        }
        remove(&mut child, number, kept);
        if stays {
            children.push(child);
        } else {
            tracing::info!("layout: dropping a second tab of {:?}", child.file());
        }
    }
    tree.children = children;
    if shown.is_some() {
        tree.info = PanelInfo::tabs(front);
    }
}

#[cfg(test)]
mod tests {
    use super::super::format::tests::tab_group;
    use super::*;

    fn group(files: &[&str], shown: usize) -> PanelState {
        let mut group = tab_group(files);
        group.info = PanelInfo::tabs(shown);
        group
    }

    fn after(mut tree: PanelState) -> PanelState {
        drop_repeats(&mut tree);
        tree
    }

    #[test]
    fn one_tab_of_a_file_stays_and_the_front_tab_stays_in_front() {
        let once = group(&["a", "b", "c"], 2);
        assert_eq!(after(once.clone()), once);
        assert_eq!(after(group(&["a", "a"], 1)), group(&["a"], 0));
        assert_eq!(after(group(&["a", "a", "b"], 2)), group(&["a", "b"], 1));
        assert_eq!(after(group(&["a", "b", "a"], 2)), group(&["b", "a"], 1));
    }

    #[test]
    fn across_groups_the_tab_in_front_stays() {
        let split = |groups| PanelState {
            panel_name: "StackPanel".into(),
            children: groups,
            info: PanelInfo::stack(vec![], gpui::Axis::Horizontal),
        };
        assert_eq!(
            after(split(vec![group(&["a", "b"], 0), group(&["b"], 0)])),
            split(vec![group(&["a"], 0), group(&["b"], 0)])
        );
    }

    #[test]
    fn tabs_that_are_more_than_a_file_all_stay() {
        let mut tree = group(&["a"], 0);
        let tab = tree.children[0].clone();
        tree.children.push(tab.clone().with_owner("a", 0));
        tree.children
            .push(tab.with_restore("k", serde_json::Value::Null));
        assert_eq!(after(tree.clone()), tree);
    }
}
