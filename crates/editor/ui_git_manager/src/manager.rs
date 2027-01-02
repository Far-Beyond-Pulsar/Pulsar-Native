//! `GitManager` behaviour: loading, selection and git operations.
//!
//! Every git call runs on the background executor; results are applied on the
//! UI thread. Calls that can finish out of order (refreshes, history pages,
//! diffs) carry a generation number so a stale answer is dropped.

use crate::commit_search;
use crate::history::{self, COMMIT_PAGE, DiffTarget, DiffTexts};
use crate::tree::{TreeItem, build_tree};
use crate::{
    BranchRow, ChangeRow, DetailFocus, DiffViewMode, GitLayout, GitManager, ListState, PendingAuth,
    PendingAuthOp, RepoPhase, git_operations::*, models::*,
};
use engine_fs::{FsProvider as _, LocalFsProvider};
use gpui::*;
use rust_i18n::t;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use ui::confirm::Confirmation;
use ui_common::{TYPING_PAUSE, after_pause};

/// The most commits filtered on every key.
const SHORT_HISTORY: usize = 500;
/// Height of a commit row in the graph layout / the compact layout.
pub(crate) const GRAPH_ROW_HEIGHT: f32 = 28.0;
pub(crate) const COMPACT_ROW_HEIGHT: f32 = 54.0;

// ── Persisted layout choice ──────────────────────────────────────────────────

fn settings_path() -> Option<PathBuf> {
    let folder = if cfg!(windows) {
        r"Pulsar\config"
    } else if cfg!(target_os = "macos") {
        "Pulsar"
    } else {
        "pulsar"
    };
    dirs::config_dir().map(|config| config.join(folder).join("git_manager.json"))
}

pub(crate) fn load_layout() -> GitLayout {
    let stored = settings_path()
        .and_then(|path| LocalFsProvider::new().read_file(&path).ok())
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
        .and_then(|value| {
            value
                .get("layout")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });
    match stored.as_deref() {
        Some("desktop") => GitLayout::Desktop,
        _ => GitLayout::Tree,
    }
}

fn save_layout(layout: GitLayout) {
    let Some(path) = settings_path() else {
        return;
    };
    let name = match layout {
        GitLayout::Tree => "tree",
        GitLayout::Desktop => "desktop",
    };
    let _ = LocalFsProvider::new().write_file_atomically(
        &path,
        serde_json::json!({ "layout": name }).to_string().as_bytes(),
    );
}

fn fingerprint(state: &RepositoryState) -> u64 {
    let mut hasher = DefaultHasher::new();
    state.current_branch.hash(&mut hasher);
    state.detached.hash(&mut hasher);
    state.has_commits.hash(&mut hasher);
    for branch in &state.branches {
        branch.name.hash(&mut hasher);
        branch.is_remote.hash(&mut hasher);
        branch.last_commit.hash(&mut hasher);
    }
    hasher.finish()
}

// Diff polling needs the working file's sub-second mtime, which `FsMetadata` (whole seconds)
// cannot give; the working tree is libgit2's real checkout.
#[expect(clippy::disallowed_methods)]
fn file_stamp(path: &Path) -> Option<(std::time::SystemTime, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.modified().ok()?, meta.len()))
}

impl GitManager {
    // ── Loading ──────────────────────────────────────────────────────────

    pub(crate) fn switch_repository(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.project_path == path {
            return;
        }

        self.project_path = path;
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        self.history_generation = self.history_generation.wrapping_add(1);
        self.diff_generation = self.diff_generation.wrapping_add(1);
        self.remote_operation_generation = self.remote_operation_generation.wrapping_add(1);

        self.phase = RepoPhase::Loading;
        self.repo_state = RepositoryState::default();
        self.refreshing = false;
        self.history_fingerprint = 0;
        self.changes_rows = Rc::new(Vec::new());
        self.changes_list = ListState::default();
        self.collapsed_changes.clear();
        self.commits.clear();
        self.search_texts = Default::default();
        self.graph = history::GraphBuilder::default();
        self.graph_lanes = 1;
        self.commits_loading = false;
        self.commits_exhausted = false;
        self.commit_list = ListState::default();
        self.commit_matches = None;
        self.selected_commit = None;
        self.commit_detail = None;
        self.commit_detail_error = None;
        self.commit_file_rows = Rc::new(Vec::new());
        self.commit_files_list = ListState::default();
        self.collapsed_commit_files.clear();
        self.avatar_cache.clear();
        self.target = None;
        self.detail_focus = DetailFocus::Working;
        self.diff_loading = false;
        self.diff_stamp = None;
        self.diff_message = None;
        self.diff.clear(cx);
        self.branch_rows = Rc::new(Vec::new());
        self.branch_list = ListState::default();
        self.collapsed_branches.clear();
        self.branch_menu_open = false;
        self.menu_rows = Rc::new(Vec::new());
        self.menu_list = ListState::default();
        self.op_error = None;
        self.notice = None;
        self.pending_summary = None;
        self.pending_auth = None;
        self.remote_busy = None;
        self.commit_busy = false;
        self.clear_commit_inputs = true;

        self.refresh(true, cx);
        cx.notify();
    }

    /// Re-read the repository. `force_diff` also reloads the open diff.
    pub(crate) fn refresh(&mut self, force_diff: bool, cx: &mut Context<Self>) {
        self.refresh_generation = self.refresh_generation.wrapping_add(1);
        let generation = self.refresh_generation;
        self.refreshing = true;
        let path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let probe = cx
                .background_executor()
                .spawn(async move { probe_repository(&path) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if gm.refresh_generation != generation {
                        return;
                    }
                    gm.refreshing = false;
                    if gm.apply_probe(probe, force_diff, cx) {
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    pub(crate) fn refresh_state(&mut self, cx: &mut Context<Self>) {
        self.refresh(true, cx);
    }

    fn apply_probe(
        &mut self,
        probe: Result<RepositoryProbe, git2::Error>,
        force_diff: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        match probe {
            Ok(RepositoryProbe::Repository(state)) => {
                let state = *state;
                let first_load = !matches!(self.phase, RepoPhase::Ready);
                // The timer re-reads the repository; when nothing changed the
                // rows built last time are still right, so nothing is rebuilt.
                if !first_load && state == self.repo_state {
                    self.retarget_selection(force_diff, cx);
                    return false;
                }
                // The merge is over, here or in a terminal: so is what it asked for.
                if self.repo_state.operation == Some(MERGE_IN_PROGRESS) && state.operation.is_none()
                {
                    self.notice = None;
                }
                let print = fingerprint(&state);
                let history_changed = print != self.history_fingerprint;
                self.phase = RepoPhase::Ready;
                self.history_fingerprint = print;
                self.repo_state = state;
                self.rebuild_changes_rows();
                self.rebuild_branch_rows();
                if first_load || history_changed {
                    self.reload_history(cx);
                }
                self.retarget_selection(force_diff, cx);
                true
            }
            Ok(RepositoryProbe::NotARepository) => {
                self.phase = RepoPhase::NotARepository;
                self.repo_state = RepositoryState::default();
                self.commits.clear();
                self.changes_rows = Rc::new(Vec::new());
                self.branch_rows = Rc::new(Vec::new());
                true
            }
            Err(error) => {
                let message = format!(
                    "Could not read the repository at {}: {}",
                    self.project_path.display(),
                    error.message()
                );
                if matches!(self.phase, RepoPhase::Ready) {
                    self.op_error = Some(message);
                } else {
                    self.phase = RepoPhase::Failed(message);
                }
                true
            }
        }
    }

    /// Re-read the repository when something in it changed, so that edits made
    /// elsewhere show up.
    pub(crate) fn start_polling(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let mut watch: Option<(PathBuf, RepositoryWatch)> = None;
            loop {
                cx.background_executor().timer(LOOK).await;
                // Busy is not looked at, so a change then is read afterwards.
                let Ok(path) = this.update(cx, |gm, _| {
                    let idle = !gm.refreshing && gm.remote_busy.is_none() && !gm.commit_busy;
                    (idle && !matches!(gm.phase, RepoPhase::Loading))
                        .then(|| gm.project_path.clone())
                }) else {
                    break;
                };
                let Some(path) = path else { continue };
                let mut next = match watch.take() {
                    Some((of, next)) if of == path => next,
                    _ => RepositoryWatch::new(path.clone()),
                };
                let (next, changed) = cx
                    .background_executor()
                    .spawn(async move {
                        let changed = next.changed();
                        (next, changed)
                    })
                    .await;
                watch = Some((path, next));
                if changed && this.update(cx, |gm, cx| gm.refresh(false, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub(crate) fn initialize_repository(&mut self, cx: &mut Context<Self>) {
        let path = self.project_path.clone();
        self.op_error = None;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { init_repository(&path) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if let Err(error) = result {
                        gm.op_error = Some(format!("Initialize failed: {}", error.message()));
                    }
                    // The re-read repaints only if the repository changed, and a
                    // refused operation changes nothing but the message.
                    cx.notify();
                    gm.refresh(true, cx);
                });
            });
        })
        .detach();
    }

    // ── History ──────────────────────────────────────────────────────────

    pub(crate) fn reload_history(&mut self, cx: &mut Context<Self>) {
        self.history_generation = self.history_generation.wrapping_add(1);
        self.commits.clear();
        self.search_texts = Default::default();
        self.graph = history::GraphBuilder::default();
        self.graph_lanes = 1;
        self.commit_matches = self.commit_matches.as_ref().map(|_| Rc::new(Vec::new()));
        self.commits_loading = false;
        self.commits_exhausted = false;
        self.load_more_commits(cx);
    }

    /// Load the next page of history; a no-op while one is in flight.
    pub(crate) fn load_more_commits(&mut self, cx: &mut Context<Self>) {
        if self.commits_loading || self.commits_exhausted {
            return;
        }
        self.commits_loading = true;
        let generation = self.history_generation;
        let skip = self.commits.len();
        let graph = self.graph.clone();
        let path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { history::load_commit_page(&path, skip, COMMIT_PAGE, graph) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if gm.history_generation != generation {
                        return;
                    }
                    gm.commits_loading = false;
                    match result {
                        Ok(page) => {
                            gm.append_commits(page.commits);
                            gm.graph = page.graph;
                            gm.commits_exhausted = page.exhausted;
                            if gm.commit_matches.is_some() {
                                gm.load_more_commits(cx);
                            }
                        }
                        Err(error) => {
                            gm.commits_exhausted = true;
                            gm.op_error =
                                Some(format!("Could not load history: {}", error.message()));
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn append_commits(&mut self, commits: Vec<GraphCommit>) {
        for commit in &commits {
            self.graph_lanes = self.graph_lanes.max(commit.graph.lane_count);
        }
        std::sync::Arc::make_mut(&mut self.search_texts)
            .extend(commits.iter().map(commit_search::text));
        self.commits.extend(commits);
        self.rebuild_commit_matches();
    }

    /// Commits matching every word of the filter, as indices into `commits`.
    pub(crate) fn rebuild_commit_matches(&mut self) {
        let words = commit_search::words(&self.commit_filter);
        self.commit_matches = (!words.is_empty())
            .then(|| Rc::new(commit_search::matches(&self.search_texts, &words)));
    }

    pub(crate) fn set_commit_filter(&mut self, text: String, cx: &mut Context<Self>) {
        if self.commit_filter == text {
            return;
        }
        self.commit_filter = text;
        // A short history is filtered as it is typed; a long one, and the
        // reading of the rest of it, once typing pauses.
        if self.commits.len() <= SHORT_HISTORY {
            self.commit_filter_wait = None;
            self.apply_commit_filter(cx);
        } else {
            self.commit_filter_wait = Some(after_pause(TYPING_PAUSE, cx, Self::search_commits));
        }
    }

    fn apply_commit_filter(&mut self, cx: &mut Context<Self>) {
        self.rebuild_commit_matches();
        self.commit_matches_changed(cx);
    }

    /// Searches a long history away from the UI thread. Dropping the task, as
    /// the next key does, drops its answer.
    fn search_commits(&mut self, cx: &mut Context<Self>) {
        let words = commit_search::words(&self.commit_filter);
        if words.is_empty() {
            return self.apply_commit_filter(cx);
        }
        let texts = self.search_texts.clone();
        let history = self.history_generation;
        self.commit_filter_wait = Some(cx.spawn(async move |this, cx| {
            let searched = texts.len();
            let matches = cx
                .background_executor()
                .spawn(async move { commit_search::matches(&texts, &words) })
                .await;
            let _ = this.update(cx, |gm, cx| {
                // Commits that came in meanwhile are searched with the rest.
                if gm.history_generation == history && gm.search_texts.len() == searched {
                    gm.commit_matches = Some(Rc::new(matches));
                    gm.commit_matches_changed(cx);
                } else {
                    gm.apply_commit_filter(cx);
                }
            });
        }));
    }

    fn commit_matches_changed(&mut self, cx: &mut Context<Self>) {
        // A filter searches the whole history, not only the pages read so far.
        if self.commit_matches.is_some() {
            self.load_more_commits(cx);
        }
        cx.notify();
    }

    /// Ensure the GitHub avatar for a commit author is loaded.
    /// Uses the commit email to derive a GitHub username; falls back gracefully.
    /// Safe to call every render — it's a no-op if the entry is already cached or in-flight.
    pub(crate) fn ensure_avatar_loaded(&mut self, email: &str, cx: &mut Context<Self>) {
        if self.avatar_cache.contains_key(email) {
            return;
        }
        let Some(username) = crate::avatar_loader::github_username_from_email(email) else {
            // Not a GitHub noreply address — remember the miss so it is never retried.
            self.avatar_cache.insert(email.to_string(), None);
            return;
        };
        let url = crate::avatar_loader::avatar_url(&username);
        self.avatar_cache.insert(email.to_string(), None);

        let email_key = email.to_string();
        let (tx, rx) = smol::channel::bounded::<Option<std::sync::Arc<gpui::RenderImage>>>(1);
        editor_task_queue::spawn_named(
            editor_task_queue::ThreadSpec::new(
                "ui git manager: ensure avatar loaded",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("ui_git_manager"),
            move || {
                let result = ui_avatar::fetch(&url);
                let _ = smol::block_on(tx.send(result.ok()));
            },
        );
        cx.spawn(async move |this, cx| {
            if let Ok(maybe) = rx.recv().await {
                cx.update(|cx| {
                    let _ = this.update(cx, |gm, cx| {
                        gm.avatar_cache.insert(email_key, maybe);
                        cx.notify();
                    });
                });
            }
        })
        .detach();
    }

    // ── Rows ─────────────────────────────────────────────────────────────

    pub(crate) fn rebuild_changes_rows(&mut self) {
        let state = &self.repo_state;
        let mut unstaged: Vec<FileChange> = state.unstaged_files.clone();
        unstaged.extend(
            state
                .untracked_files
                .iter()
                .map(|path| FileChange::new(path.clone(), ChangeStatus::Untracked)),
        );
        let mut staged = state.staged_files.clone();

        // The filter narrows both lists by path, case-insensitively.
        let words: Vec<String> = self
            .changes_filter
            .split_whitespace()
            .map(str::to_lowercase)
            .collect();
        if !words.is_empty() {
            let keep = |change: &FileChange| {
                let path = change.path.to_lowercase();
                words.iter().all(|word| path.contains(word))
            };
            unstaged.retain(keep);
            staged.retain(keep);
        }

        if self.layout == GitLayout::Desktop {
            // One row per file; the checkbox shows whether it is staged.
            let mut merged: Vec<(String, (FileChange, bool, bool))> = Vec::new();
            let mut index: std::collections::HashMap<String, usize> = Default::default();
            for (list, is_staged) in [(&unstaged, false), (&staged, true)] {
                for change in list {
                    match index.get(&change.path) {
                        Some(&i) => {
                            if is_staged {
                                merged[i].1.1 = true;
                            } else {
                                merged[i].1.2 = true;
                            }
                        }
                        None => {
                            index.insert(change.path.clone(), merged.len());
                            merged.push((
                                change.path.clone(),
                                (change.clone(), is_staged, !is_staged),
                            ));
                        }
                    }
                }
            }
            merged.sort_by_key(|entry| entry.0.to_lowercase());
            self.changes_rows = Rc::new(
                merged
                    .into_iter()
                    .map(|(_, (change, staged, unstaged))| ChangeRow::Flat {
                        change,
                        staged,
                        unstaged,
                    })
                    .collect(),
            );
            return;
        }

        let mut rows = Vec::new();
        for (files, is_staged) in [(staged, true), (unstaged, false)] {
            if files.is_empty() {
                continue;
            }
            let section_key = if is_staged {
                "section:staged"
            } else {
                "section:changes"
            };
            let collapsed = self.collapsed_changes.contains(section_key);
            rows.push(ChangeRow::Section {
                staged: is_staged,
                count: files.len(),
                collapsed,
            });
            if collapsed {
                continue;
            }
            let items: Vec<(String, FileChange)> = files
                .into_iter()
                .map(|change| (change.path.clone(), change))
                .collect();
            let prefix = if is_staged { "staged" } else { "changes" };
            for item in build_tree(&items, prefix, &self.collapsed_changes, true) {
                rows.push(match item {
                    TreeItem::Folder {
                        key,
                        name,
                        depth,
                        count,
                        collapsed,
                    } => ChangeRow::Folder {
                        key,
                        name,
                        depth,
                        count,
                        collapsed,
                    },
                    TreeItem::Leaf { item, depth } => ChangeRow::File {
                        change: item,
                        staged: is_staged,
                        depth,
                    },
                });
            }
        }
        self.changes_rows = Rc::new(rows);
    }

    pub(crate) fn rebuild_branch_rows(&mut self) {
        let branches = &self.repo_state.branches;

        // Sidebar: local / remote sections as a tree of `feature/…` folders.
        let mut rows = Vec::new();
        for (remote, title, key) in [
            (false, "Local", "branches:local"),
            (true, "Remote", "branches:remote"),
        ] {
            let items: Vec<(String, Branch)> = branches
                .iter()
                .filter(|b| b.is_remote == remote && !b.name.ends_with("/HEAD"))
                .map(|b| (b.name.clone(), b.clone()))
                .collect();
            if items.is_empty() {
                continue;
            }
            let collapsed = self.collapsed_branches.contains(key);
            rows.push(BranchRow::Section {
                key: key.to_string(),
                title,
                count: items.len(),
                collapsed,
            });
            if collapsed {
                continue;
            }
            for item in build_tree(&items, key, &self.collapsed_branches, true) {
                rows.push(match item {
                    TreeItem::Folder {
                        key,
                        name,
                        depth,
                        collapsed,
                        ..
                    } => BranchRow::Folder {
                        key,
                        name,
                        depth,
                        collapsed,
                    },
                    TreeItem::Leaf { item, depth } => BranchRow::Branch {
                        label: item
                            .name
                            .rsplit('/')
                            .next()
                            .unwrap_or(&item.name)
                            .to_string(),
                        branch: item,
                        depth,
                    },
                });
            }
        }
        self.branch_rows = Rc::new(rows);

        // Menu: filtered, flat, with a "create" entry for a new name.
        let filter = self.branch_filter.trim().to_lowercase();
        let mut menu = Vec::new();
        let typed = self.branch_filter.trim().to_string();
        let exists = branches.iter().any(|b| !b.is_remote && b.name == typed);
        if !typed.is_empty() && !exists && self.repo_state.has_commits {
            menu.push(BranchRow::Create { name: typed });
        }
        for (remote, title, key) in [
            (false, "Local", "menu:local"),
            (true, "Remote", "menu:remote"),
        ] {
            let mut matching: Vec<&Branch> = branches
                .iter()
                .filter(|b| b.is_remote == remote && !b.name.ends_with("/HEAD"))
                .filter(|b| filter.is_empty() || b.name.to_lowercase().contains(&filter))
                .collect();
            if matching.is_empty() {
                continue;
            }
            matching.sort_by(|a, b| {
                b.is_current
                    .cmp(&a.is_current)
                    .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            });
            menu.push(BranchRow::Section {
                key: key.to_string(),
                title,
                count: matching.len(),
                collapsed: false,
            });
            for branch in matching {
                menu.push(BranchRow::Branch {
                    label: branch.name.clone(),
                    branch: branch.clone(),
                    depth: 0,
                });
            }
        }
        self.menu_rows = Rc::new(menu);
    }

    pub(crate) fn rebuild_commit_file_rows(&mut self) {
        let Some(detail) = &self.commit_detail else {
            self.commit_file_rows = Rc::new(Vec::new());
            return;
        };
        let items: Vec<(String, FileChange)> = detail
            .files
            .iter()
            .map(|file| (file.path.clone(), file.clone()))
            .collect();
        self.commit_file_rows = Rc::new(build_tree(
            &items,
            "commit",
            &self.collapsed_commit_files,
            self.layout == GitLayout::Tree,
        ));
    }

    pub(crate) fn toggle_collapsed(&mut self, key: &str, cx: &mut Context<Self>) {
        let set = if key.starts_with("branches:") {
            &mut self.collapsed_branches
        } else if key.starts_with("commit:") {
            &mut self.collapsed_commit_files
        } else {
            &mut self.collapsed_changes
        };
        if !set.remove(key) {
            set.insert(key.to_string());
        }
        self.rebuild_changes_rows();
        self.rebuild_branch_rows();
        self.rebuild_commit_file_rows();
        cx.notify();
    }

    // ── Layout ───────────────────────────────────────────────────────────

    pub(crate) fn set_layout(&mut self, layout: GitLayout, cx: &mut Context<Self>) {
        if self.layout == layout {
            return;
        }
        self.layout = layout;
        save_layout(layout);
        self.rebuild_changes_rows();
        self.rebuild_commit_file_rows();
        cx.notify();
    }

    pub(crate) fn set_desktop_tab(&mut self, tab: crate::DesktopTab, cx: &mut Context<Self>) {
        self.desktop_tab = tab;
        match tab {
            crate::DesktopTab::Changes => self.detail_focus = DetailFocus::Working,
            crate::DesktopTab::History => {
                self.detail_focus = DetailFocus::Commit;
                if self.selected_commit.is_none()
                    && let Some(first) = self.commits.first().map(|c| c.hash.clone())
                {
                    self.select_commit(first, cx);
                    return;
                }
            }
        }
        cx.notify();
    }

    pub(crate) fn toggle_diff_view_mode(&mut self, cx: &mut Context<Self>) {
        self.diff_mode = match self.diff_mode {
            DiffViewMode::Unified => DiffViewMode::SideBySide,
            DiffViewMode::SideBySide => DiffViewMode::Unified,
        };
        cx.notify();
    }

    // ── Selection and diffs ──────────────────────────────────────────────

    /// Show the diff of a working-tree file.
    pub(crate) fn select_working_file(
        &mut self,
        change: &FileChange,
        staged: bool,
        cx: &mut Context<Self>,
    ) {
        self.detail_focus = DetailFocus::Working;
        let target = if staged {
            DiffTarget::Staged {
                path: change.path.clone(),
                old_path: change.old_path.clone(),
            }
        } else {
            DiffTarget::Unstaged {
                path: change.path.clone(),
            }
        };
        self.load_diff(target, cx);
    }

    pub(crate) fn select_commit(&mut self, hash: String, cx: &mut Context<Self>) {
        self.detail_focus = DetailFocus::Commit;
        self.selected_commit = Some(hash.clone());
        self.commit_detail = None;
        self.commit_detail_error = None;
        self.commit_file_rows = Rc::new(Vec::new());
        self.collapsed_commit_files.clear();
        self.target = None;
        self.diff_message = None;
        self.diff.clear(cx);
        cx.notify();

        let path = self.project_path.clone();
        let wanted = hash.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { history::load_commit_detail(&path, &wanted) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if gm.selected_commit.as_deref() != Some(hash.as_str()) {
                        return;
                    }
                    match result {
                        Ok(detail) => {
                            let first = detail.files.first().cloned();
                            gm.commit_detail = Some(detail);
                            gm.rebuild_commit_file_rows();
                            if let Some(file) = first {
                                gm.select_commit_file(&file, cx);
                            }
                        }
                        Err(error) => gm.commit_detail_error = Some(error.message().to_string()),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn select_commit_file(&mut self, file: &FileChange, cx: &mut Context<Self>) {
        let Some(hash) = self.selected_commit.clone() else {
            return;
        };
        self.detail_focus = DetailFocus::Commit;
        self.load_diff(
            DiffTarget::Commit {
                hash,
                path: file.path.clone(),
                old_path: file.old_path.clone(),
            },
            cx,
        );
    }

    fn working_path(&self, relative: &str) -> PathBuf {
        self.project_path.join(relative)
    }

    pub(crate) fn load_diff(&mut self, target: DiffTarget, cx: &mut Context<Self>) {
        self.diff_generation = self.diff_generation.wrapping_add(1);
        let generation = self.diff_generation;
        self.diff_loading = true;
        self.diff_message = None;
        self.diff_stamp = match &target {
            DiffTarget::Unstaged { path } | DiffTarget::Staged { path, .. } => {
                file_stamp(&self.working_path(path))
            }
            DiffTarget::Commit { .. } => None,
        };
        self.target = Some(target.clone());
        cx.notify();

        let repo_path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let wanted = target.clone();
            let result = cx
                .background_executor()
                .spawn(async move { history::load_diff_texts(&repo_path, &wanted) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if gm.diff_generation != generation {
                        return;
                    }
                    gm.diff_loading = false;
                    match result {
                        Ok(DiffTexts::Text { old, new }) => {
                            gm.diff_message = None;
                            gm.diff.show(target.path(), &old, &new, cx);
                        }
                        Ok(DiffTexts::Unsupported(reason)) => {
                            gm.diff_message = Some(reason);
                            gm.diff.clear(cx);
                        }
                        Err(error) => {
                            gm.diff_message = Some(error.message().to_string());
                            gm.diff.clear(cx);
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.diff_generation = self.diff_generation.wrapping_add(1);
        self.target = None;
        self.diff_loading = false;
        self.diff_message = None;
        self.diff.clear(cx);
    }

    /// After the repository changed: keep the selected working file pointing
    /// at the side (staged / unstaged) it now lives on, or drop it.
    fn retarget_selection(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(current) = self.target.clone() else {
            return;
        };
        let (path, was_staged) = match &current {
            DiffTarget::Staged { path, .. } => (path.clone(), true),
            DiffTarget::Unstaged { path } => (path.clone(), false),
            DiffTarget::Commit { .. } => return,
        };
        let state = &self.repo_state;
        let staged = state.staged_files.iter().find(|f| f.path == path).cloned();
        let unstaged = state.unstaged_files.iter().any(|f| f.path == path)
            || state.untracked_files.contains(&path);
        let make_staged = |f: FileChange| DiffTarget::Staged {
            path: f.path,
            old_path: f.old_path,
        };
        let make_unstaged = || DiffTarget::Unstaged { path: path.clone() };
        let next = if was_staged {
            staged
                .map(make_staged)
                .or_else(|| unstaged.then(make_unstaged))
        } else if unstaged {
            Some(make_unstaged())
        } else {
            staged.map(make_staged)
        };
        match next {
            None => self.clear_selection(cx),
            Some(next) => {
                let changed_on_disk = file_stamp(&self.working_path(&path)) != self.diff_stamp;
                if force || next != current || changed_on_disk {
                    self.load_diff(next, cx);
                }
            }
        }
    }

    // ── Staging, discarding, committing ──────────────────────────────────

    /// Run a blocking git call, report a failure, then refresh.
    fn run_blocking<F>(&mut self, what: &'static str, work: F, cx: &mut Context<Self>)
    where
        F: FnOnce(&Path) -> Result<(), git2::Error> + Send + 'static,
    {
        let path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { work(&path) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if let Err(error) = &result {
                        gm.op_error = Some(format!("{} failed: {}", what, error.message()));
                    }
                    // The re-read repaints only if the repository changed, and a
                    // refused operation changes nothing but the message.
                    cx.notify();
                    gm.refresh(true, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn stage_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        self.run_blocking("Stage", move |repo| stage_file(repo, &file_path), cx);
    }

    pub(crate) fn unstage_file(&mut self, file_path: String, cx: &mut Context<Self>) {
        self.run_blocking("Unstage", move |repo| unstage_file(repo, &file_path), cx);
    }

    pub(crate) fn stage_all(&mut self, cx: &mut Context<Self>) {
        self.run_blocking("Stage all", stage_all_files, cx);
    }

    pub(crate) fn unstage_all(&mut self, cx: &mut Context<Self>) {
        self.run_blocking("Unstage all", unstage_all_files, cx);
    }

    /// [`Self::discard_file_changes`], asking first when work would be lost.
    pub(crate) fn request_discard(
        &mut self,
        path: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(loss) = discard_loss(&self.repo_state, path) else {
            self.discard_file_changes(path, cx);
            return;
        };
        let (title, message, ok) = match loss {
            DiscardLoss::File => (
                t!("Discard.File.Title"),
                t!("Discard.File.Message", path = &path),
                t!("Discard.File.Ok"),
            ),
            DiscardLoss::Edits => (
                t!("Discard.Edits.Title"),
                t!("Discard.Edits.Message", path = &path),
                t!("Discard.Edits.Ok"),
            ),
        };
        let what = Confirmation::new(title.to_string())
            .message(message.to_string())
            .ok_text(ok.to_string())
            .danger();
        let path = path.to_string();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.discard_file_changes(&path, cx)
        });
        cx.notify();
    }

    pub(crate) fn discard_file_changes(&mut self, path: &str, cx: &mut Context<Self>) {
        let file_path = path.to_string();
        self.run_blocking(
            "Discard",
            move |repo| discard_file_changes(repo, &file_path),
            cx,
        );
    }

    pub(crate) fn append_gitignore(&mut self, line: String, cx: &mut Context<Self>) {
        self.run_blocking("Ignore", move |repo| append_to_gitignore(repo, &line), cx);
    }

    pub(crate) fn open_in_explorer(&mut self, path: &str, _cx: &mut Context<Self>) {
        open_in_explorer(&self.project_path.join(path));
    }

    pub(crate) fn commit_changes(&mut self, cx: &mut Context<Self>) {
        if self.commit_busy {
            return;
        }
        let summary = self.commit_message_input.read(cx).text().to_string();
        let summary = summary.trim().to_string();
        if summary.is_empty() {
            self.op_error = Some("Enter a commit summary first".to_string());
            cx.notify();
            return;
        }
        if self.repo_state.staged_files.is_empty() && self.repo_state.operation.is_none() {
            self.op_error = Some("Stage at least one file to commit".to_string());
            cx.notify();
            return;
        }
        let description = self.commit_description_input.read(cx).text().to_string();
        let message = if description.trim().is_empty() {
            summary
        } else {
            format!("{}\n\n{}", summary, description.trim())
        };

        self.commit_busy = true;
        self.op_error = None;
        let path = self.project_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { commit_staged_changes(&path, &message) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    gm.commit_busy = false;
                    match result {
                        Ok(()) => gm.clear_commit_inputs = true,
                        Err(error) => {
                            gm.op_error = Some(format!("Commit failed: {}", error.message()));
                        }
                    }
                    gm.refresh(true, cx);
                    cx.notify();
                });
            });
        })
        .detach();
    }

    // ── Branches ─────────────────────────────────────────────────────────

    pub(crate) fn toggle_branch_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.branch_menu_open = !self.branch_menu_open;
        if self.branch_menu_open {
            self.branch_filter.clear();
            self.branch_filter_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.rebuild_branch_rows();
            let handle = self.branch_filter_input.focus_handle(cx);
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    pub(crate) fn close_branch_menu(&mut self, cx: &mut Context<Self>) {
        if self.branch_menu_open {
            self.branch_menu_open = false;
            cx.notify();
        }
    }

    fn submit_branch_filter_target(&self) -> Option<BranchRow> {
        self.menu_rows
            .iter()
            .find(|row| matches!(row, BranchRow::Create { .. } | BranchRow::Branch { .. }))
            .cloned()
    }

    /// Enter in the branch menu: create the typed branch, or switch to the
    /// first match.
    pub(crate) fn submit_branch_filter(&mut self, cx: &mut Context<Self>) {
        match self.submit_branch_filter_target() {
            Some(BranchRow::Create { name }) => self.create_branch(name, cx),
            Some(BranchRow::Branch { branch, .. }) => self.switch_branch(branch.name, cx),
            _ => {}
        }
    }

    pub(crate) fn switch_branch(&mut self, branch_name: String, cx: &mut Context<Self>) {
        self.branch_menu_open = false;
        self.remote_operation_generation = self.remote_operation_generation.wrapping_add(1);
        let generation = self.remote_operation_generation;
        self.pending_auth = None;
        self.op_error = None;
        let path = self.project_path.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { switch_branch(&path, &branch_name) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if gm.remote_operation_generation != generation {
                        return;
                    }
                    if let Err(error) = &result {
                        gm.op_error = Some(format!("Switch failed: {}", error.message()));
                    }
                    // The re-read repaints only if the repository changed, and a
                    // refused operation changes nothing but the message.
                    cx.notify();
                    gm.refresh(true, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn create_branch(&mut self, name: String, cx: &mut Context<Self>) {
        self.branch_menu_open = false;
        cx.notify();
        self.run_blocking(
            "Create branch",
            move |repo| history::create_branch(repo, &name),
            cx,
        );
    }

    // ── Merging ──────────────────────────────────────────────────────────

    pub(crate) fn request_merge(
        &mut self,
        branch: String,
        remote: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_branch_menu(cx);
        let into = self.repo_state.current_branch.clone();
        let what =
            Confirmation::new(t!("Merge.Ask.Title", branch = &branch, into = &into).to_string())
                .message(t!("Merge.Ask.Message").to_string())
                .ok_text(t!("Merge.Ask.Ok").to_string());
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.merge(branch, remote, cx)
        });
        cx.notify();
    }

    fn merge(&mut self, branch: String, remote: bool, cx: &mut Context<Self>) {
        self.op_error = None;
        self.notice = None;
        let into = self.repo_state.current_branch.clone();
        let kind = if remote {
            git2::BranchType::Remote
        } else {
            git2::BranchType::Local
        };
        let path = self.project_path.clone();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let name = branch.clone();
            let result = cx
                .background_executor()
                .spawn(async move { merge_branch(&path, &name, kind) })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    match result {
                        Ok(MergeOutcome::UpToDate) => {
                            gm.notice = Some(
                                t!("Merge.UpToDate", branch = &branch, into = &into).to_string(),
                            );
                        }
                        Ok(MergeOutcome::FastForwarded | MergeOutcome::Merged) => {
                            gm.notice =
                                Some(t!("Merge.Done", branch = &branch, into = &into).to_string());
                        }
                        Ok(MergeOutcome::Conflicts(_)) => {
                            gm.notice = Some(t!("Merge.Conflicts").to_string());
                            gm.pending_summary = Some(merge_message(&branch, &into));
                        }
                        Err(error) => {
                            gm.op_error = Some(format!("Merge failed: {}", error.message()));
                        }
                    }
                    // The re-read repaints only if the repository changed, and a
                    // refused operation changes nothing but the message.
                    cx.notify();
                    gm.refresh(true, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn request_abort_merge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let what = Confirmation::new(t!("Abort.Title").to_string())
            .message(t!("Abort.Message").to_string())
            .ok_text(t!("Abort.Ok").to_string())
            .danger();
        self.confirm.ask(what, window, cx, |this, _, cx| {
            this.notice = None;
            this.clear_commit_inputs = true;
            this.run_blocking("Abort merge", abort_merge, cx);
        });
        cx.notify();
    }

    pub(crate) fn request_take_side(
        &mut self,
        conflict: &Conflict,
        side: ConflictSide,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (title, kept) = match side {
            ConflictSide::Ours => (t!("Take.Ours.Title"), conflict.in_ours),
            ConflictSide::Theirs => (t!("Take.Theirs.Title"), conflict.in_theirs),
        };
        let path = conflict.path.clone();
        let message = if kept {
            t!("Take.Message", path = &path)
        } else {
            t!("Take.Delete.Message", path = &path)
        };
        let what = Confirmation::new(title.to_string())
            .message(message.to_string())
            .ok_text(t!("Take.Ok").to_string())
            .danger();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.run_blocking(
                "Resolve",
                move |repo| resolve_conflict(repo, &path, side),
                cx,
            );
        });
        cx.notify();
    }

    /// Stage a file the user settled by hand, asking when markers are left.
    pub(crate) fn request_mark_resolved(
        &mut self,
        conflict: &Conflict,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = conflict.path.clone();
        if conflict.binary || !has_conflict_markers(&self.project_path, &path) {
            self.stage_file(path, cx);
            return;
        }
        let what = Confirmation::new(t!("Markers.Title").to_string())
            .message(t!("Markers.Message", path = &path).to_string())
            .ok_text(t!("Markers.Ok").to_string())
            .danger();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.stage_file(path, cx)
        });
        cx.notify();
    }

    // ── Stashes ──────────────────────────────────────────────────────────

    /// Stash every change, named after the commit summary if one is typed.
    pub(crate) fn stash(&mut self, cx: &mut Context<Self>) {
        let message = self.commit_message_input.read(cx).text().to_string();
        self.op_error = None;
        self.run_blocking("Stash", move |repo| stash_changes(repo, &message), cx);
    }

    pub(crate) fn restore_stash(&mut self, id: String, cx: &mut Context<Self>) {
        self.op_error = None;
        self.run_blocking("Restore", move |repo| restore_stash(repo, &id), cx);
    }

    pub(crate) fn request_drop_stash(
        &mut self,
        stash: &Stash,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let what = Confirmation::new(t!("DeleteStash.Title").to_string())
            .message(t!("DeleteStash.Message", message = &stash.message).to_string())
            .ok_text(t!("DeleteStash.Ok").to_string())
            .danger();
        let id = stash.id.clone();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.run_blocking("Delete stash", move |repo| drop_stash(repo, &id), cx);
        });
        cx.notify();
    }

    // ── Deleting branches ────────────────────────────────────────────────

    pub(crate) fn request_delete_branch(
        &mut self,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_branch_menu(cx);
        let loss = match branch_loss(&self.project_path, &name) {
            Ok(loss) => loss,
            Err(error) => {
                self.op_error = Some(format!("Delete branch failed: {}", error.message()));
                cx.notify();
                return;
            }
        };
        let message = if loss.unique_commits == 0 {
            t!("DeleteBranch.Kept")
        } else {
            t!(
                "DeleteBranch.Lost",
                count = loss.unique_commits,
                tip = format!("{:.7}", loss.tip)
            )
        };
        let what = Confirmation::new(t!("DeleteBranch.Title", branch = &name).to_string())
            .message(message.to_string())
            .ok_text(t!("DeleteBranch.Ok").to_string())
            .danger();
        self.confirm.ask(what, window, cx, move |this, _, cx| {
            this.run_blocking(
                "Delete branch",
                move |repo| delete_branch(repo, &name, loss.tip),
                cx,
            );
        });
        cx.notify();
    }

    // ── Remote operations ────────────────────────────────────────────────

    pub(crate) fn fetch(&mut self, cx: &mut Context<Self>) {
        self.run_remote_op(PendingAuthOp::Fetch, None, None, cx);
    }

    pub(crate) fn push(&mut self, cx: &mut Context<Self>) {
        self.run_remote_op(PendingAuthOp::Push, None, None, cx);
    }

    pub(crate) fn pull(&mut self, cx: &mut Context<Self>) {
        self.run_remote_op(PendingAuthOp::Pull, None, None, cx);
    }

    pub fn retry_with_auth(&mut self, cx: &mut Context<Self>) {
        let pending_auth = match self.pending_auth.take() {
            Some(pending_auth) => pending_auth,
            None => return,
        };
        let username = self.auth_username_input.read(cx).text().to_string();
        let password = self.auth_password_input.read(cx).text().to_string();
        self.op_error = None;
        self.run_remote_op(
            pending_auth.op,
            Some((username, password)),
            Some(pending_auth.context),
            cx,
        );
    }

    pub fn cancel_auth(&mut self, cx: &mut Context<Self>) {
        self.pending_auth = None;
        self.op_error = None;
        cx.notify();
    }

    fn run_remote_op(
        &mut self,
        op: PendingAuthOp,
        explicit_creds: Option<(String, String)>,
        expected_context: Option<RemoteOperationContext>,
        cx: &mut Context<Self>,
    ) {
        let path = self.project_path.clone();
        self.remote_operation_generation = self.remote_operation_generation.wrapping_add(1);
        let generation = self.remote_operation_generation;
        self.pending_auth = None;
        self.op_error = None;
        self.remote_busy = Some(op);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let attempt = cx
                .background_executor()
                .spawn(async move {
                    execute_remote_operation(&path, op.kind(), explicit_creds, expected_context)
                })
                .await;
            cx.update(|cx| {
                let _ = this.update(cx, |gm, cx| {
                    if gm.remote_operation_generation != generation {
                        return;
                    }
                    gm.remote_busy = None;
                    match attempt.result {
                        Ok(()) => {}
                        Err(error) if is_auth_error(&error) => {
                            if let Some(context) = attempt.context {
                                gm.pending_auth = Some(PendingAuth { op, context });
                                gm.op_error = Some("Authentication required".to_string());
                            } else {
                                gm.op_error =
                                    Some(format!("{} failed: {}", op.label(), error.message()));
                            }
                        }
                        Err(error) => {
                            gm.op_error =
                                Some(format!("{} failed: {}", op.label(), error.message()));
                        }
                    }
                    // The re-read repaints only if the repository changed, and a
                    // refused operation changes nothing but the message.
                    cx.notify();
                    gm.refresh(true, cx);
                });
            });
        })
        .detach();
    }

    pub(crate) fn dismiss_notice(&mut self, cx: &mut Context<Self>) {
        self.notice = None;
        cx.notify();
    }

    pub(crate) fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.op_error = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use crate::GitManager;
    use crate::git_operations::test_support::{commit, repository, write};
    use crate::git_operations::{ConflictSide, commit_staged_changes, resolve_conflict};
    // Not `super::*`: its `gpui::*` would shadow the built-in `#[test]`.
    use gpui::{
        AppContext as _, Context, Entity, IntoElement, Render, TestAppContext, VisualTestContext,
        Window, div,
    };
    use std::cell::RefCell;
    use std::path::Path;
    use std::rc::Rc;

    struct Window_;

    impl Render for Window_ {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
        }
    }

    fn manager<'a>(
        path: &Path,
        cx: &'a mut TestAppContext,
    ) -> (Entity<GitManager>, &'a mut VisualTestContext) {
        cx.update(ui::init);
        let (_, cx) = cx.add_window_view(|_, _| Window_);
        let manager =
            cx.update(|window, cx| cx.new(|cx| GitManager::new(path.to_path_buf(), window, cx)));
        cx.run_until_parked();
        (manager, cx)
    }

    /// A branch `other` whose change to `a.txt` conflicts with the current one.
    fn diverged() -> tempfile::TempDir {
        let dir = repository();
        let repo = git2::Repository::open(dir.path()).expect("open");
        let base = repo.head().expect("head").peel_to_commit().expect("commit");
        let main = repo.head().expect("head").name().expect("name").to_string();
        repo.branch("other", &base, false).expect("branch");
        repo.set_head("refs/heads/other").expect("switch");
        commit(dir.path(), "a.txt", b"theirs\n");
        repo.set_head(&main).expect("switch back");
        repo.checkout_head(Some(git2::build::CheckoutBuilder::new().force()))
            .expect("checkout");
        commit(dir.path(), "a.txt", b"ours\n");
        dir
    }

    #[gpui::test]
    fn a_refused_merge_shows_why(cx: &mut TestAppContext) {
        let dir = diverged();
        write(dir.path(), "a.txt", b"not committed\n");
        let (manager, cx) = manager(dir.path(), cx);
        let repainted = Rc::new(RefCell::new(None));
        cx.update(|_, cx| {
            let repainted = repainted.clone();
            cx.observe(&manager, move |manager, cx| {
                *repainted.borrow_mut() = manager.read(cx).op_error.clone();
            })
            .detach();
        });

        manager.update(cx, |manager, cx| manager.merge("other".into(), false, cx));
        cx.run_until_parked();

        let shown = repainted
            .borrow()
            .clone()
            .expect("a repaint with the error");
        assert!(shown.contains("Commit or stash"), "{shown}");
    }

    #[gpui::test]
    fn the_conflict_banner_goes_when_the_merge_is_completed(cx: &mut TestAppContext) {
        let dir = diverged();
        let (manager, cx) = manager(dir.path(), cx);
        manager.update(cx, |manager, cx| manager.merge("other".into(), false, cx));
        cx.run_until_parked();
        manager.update(cx, |manager, _| assert!(manager.notice.is_some()));

        resolve_conflict(dir.path(), "a.txt", ConflictSide::Ours).expect("resolve");
        commit_staged_changes(dir.path(), "Merge branch 'other'").expect("commit");
        manager.update(cx, |manager, cx| manager.refresh(true, cx));
        cx.run_until_parked();

        manager.update(cx, |manager, _| assert_eq!(manager.notice, None));
    }
}
