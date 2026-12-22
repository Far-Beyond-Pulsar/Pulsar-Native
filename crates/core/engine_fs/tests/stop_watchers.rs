//! `stop_file_index_watchers`: what a game library calls at the end of Play.
//! A test binary of its own: it stops every watcher of the process.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_fs::watchers::{start_file_index_watcher, stop_file_index_watchers};
use engine_fs::ProjectFileIndex;

/// Watcher threads of `root` still running.
fn running(root: &std::path::Path) -> usize {
    let title = format!("Project file index watcher: {}", root.display());
    editor_task_queue::global()
        .snapshots()
        .iter()
        .filter(|task| task.title == title && !task.status.is_finished())
        .count()
}

fn wait_for_none(root: &std::path::Path) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while running(root) > 0 {
        assert!(Instant::now() < deadline, "the watcher did not stop");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn stopping_ends_the_watcher_threads_twice_is_harmless_and_it_can_start_again() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path().to_path_buf();
    let index = Arc::new(ProjectFileIndex::open(root.clone()).unwrap());

    start_file_index_watcher(root.clone(), index.clone()).unwrap();
    assert_eq!(running(&root), 1);
    stop_file_index_watchers();
    wait_for_none(&root);
    stop_file_index_watchers();

    start_file_index_watcher(root.clone(), index).unwrap();
    assert_eq!(running(&root), 1, "not watched again after a stop");
    stop_file_index_watchers();
    wait_for_none(&root);
}
