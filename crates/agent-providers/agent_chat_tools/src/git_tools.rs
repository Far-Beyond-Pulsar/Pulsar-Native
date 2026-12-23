//! Git tools for the chat agent: structured [`git2`] operations over the workspace
//! repository — the agent's checkpoint backbone. There is deliberately no shell and
//! no arbitrary-command escape hatch; each tool is one bounded operation (status,
//! diff, log, commit, restore).
//!
//! Risk classification lives in [`crate::policy`]: the reads run automatically.
//! `git_commit` asks on every call, with [`commit_preview`] on its card, and
//! `git_restore` asks because it overwrites working-tree state.
//!
//! The pure cores ([`status_json`], [`diff_json`], [`log_json`], [`commit_json`],
//! [`restore_json`]) take a repository root and are unit tested against temporary
//! git2-created repositories; the `#[tool]` functions only resolve the workspace
//! root from the filesystem tooling state (like `fs_tools`) and delegate.

use anyhow::{anyhow, bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;
use tool_registry::{PluginToolRegistry, ToolRegistry};
use tool_registry_macros::tool;

/// Cap on the patch text `git_diff` returns (bytes); beyond it the output is cut
/// with a notice, following the bounded-output convention of fs_tools/chat_files.
const MAX_DIFF_BYTES: usize = 128 * 1024;
/// Cap on entries reported by `git_status`.
const MAX_STATUS_ENTRIES: usize = 500;
const DEFAULT_LOG_LIMIT: i64 = 10;
const MAX_LOG_LIMIT: i64 = 100;

pub fn register_tools(registry: &mut ToolRegistry) {
    registry.merge_plugin(&PluginToolRegistry::from_namespace(module_path!()));
}

fn workspace_root() -> Result<PathBuf> {
    crate::fs_tools::workspace_root().context("Workspace root unavailable for the git tools")
}

/// Open the repository containing `root`, turning "no repository here" into an
/// actionable message instead of a bare libgit2 error.
fn open_repo(root: &Path) -> Result<git2::Repository> {
    git2::Repository::discover(root).map_err(|error| {
        if error.code() == git2::ErrorCode::NotFound {
            anyhow!(
                "The project is not a git repository (nothing found at or above {}). The git \
                 tools need the workspace to live inside a git repository — tell the user to \
                 run `git init` in the project root, or open the project from inside an \
                 existing repository.",
                root.display()
            )
        } else {
            anyhow!(error)
        }
    })
}

/// Validate a model-supplied path as relative to the workspace/repository root and
/// normalize it. Absolute paths and `..` escapes are refused; globs are not (these
/// name real files, they do not match patterns).
fn validate_rel_path(raw: &str) -> Result<PathBuf> {
    let raw = raw.trim();
    ensure!(!raw.is_empty(), "Path must not be empty.");
    let normalized = raw.replace('\\', "/");
    let candidate = Path::new(&normalized);
    ensure!(
        !candidate.is_absolute(),
        "Paths must be relative to the repository root: {raw}"
    );
    let mut out = PathBuf::new();
    for component in candidate.components() {
        match component {
            Component::Normal(part) => out.push(part),
            Component::CurDir => {}
            _ => bail!(
                "Path must stay inside the repository root (no '..' or drive prefixes): {raw}"
            ),
        }
    }
    ensure!(!out.as_os_str().is_empty(), "Path must not be empty.");
    Ok(out)
}

/// Parse a `paths` argument: each entry validated, duplicates dropped. `Some([])`
/// is an error (ambiguous between "nothing" and "everything"); `None` means the
/// caller's unscoped mode.
fn parse_paths(paths: &Option<Vec<String>>) -> Result<Option<Vec<PathBuf>>> {
    let Some(list) = paths else { return Ok(None) };
    let mut out = Vec::new();
    for raw in list {
        let rel = validate_rel_path(raw)?;
        if !out.contains(&rel) {
            out.push(rel);
        }
    }
    ensure!(
        !out.is_empty(),
        "Provide at least one path, or omit `paths` entirely."
    );
    Ok(Some(out))
}

fn to_posix(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The current HEAD commit, or `None` on an unborn branch (a fresh repository).
fn head_commit(repo: &git2::Repository) -> Option<git2::Commit<'_>> {
    repo.head()
        .ok()
        .and_then(|head| head.target())
        .and_then(|oid| repo.find_commit(oid).ok())
}

fn resolve_commit_tree<'repo>(
    repo: &'repo git2::Repository,
    rev: &str,
) -> Result<git2::Tree<'repo>> {
    let rev = rev.trim();
    ensure!(!rev.is_empty(), "Revision must not be empty.");
    let object = repo
        .revparse_single(rev)
        .with_context(|| format!("Unknown revision '{rev}'"))?;
    Ok(object.peel_to_commit()?.tree()?)
}

fn short_hash(oid: git2::Oid) -> String {
    oid.to_string()[..12].to_string()
}

// ── git_status ────────────────────────────────────────────────────────────────

/// Porcelain-style two-letter code (`XY`): X is index-vs-HEAD, Y worktree-vs-index;
/// `??` marks untracked. Mirrors what `git status --short` would print.
fn porcelain_code(status: git2::Status) -> String {
    if status.is_wt_new() {
        return "??".to_string();
    }
    let x = if status.is_index_new() {
        'A'
    } else if status.is_index_modified() {
        'M'
    } else if status.is_index_deleted() {
        'D'
    } else if status.is_index_renamed() {
        'R'
    } else if status.is_index_typechange() {
        'T'
    } else {
        '.'
    };
    let y = if status.is_wt_modified() {
        'M'
    } else if status.is_wt_deleted() {
        'D'
    } else if status.is_wt_typechange() {
        'T'
    } else {
        '.'
    };
    format!("{x}{y}")
}

fn ahead_behind_json(repo: &git2::Repository) -> Value {
    let Ok(head) = repo.head() else {
        return Value::Null;
    };
    if !head.is_branch() {
        return Value::Null;
    }
    let Some(local) = head.target() else {
        return Value::Null;
    };
    let Ok(shorthand) = head.shorthand() else {
        return Value::Null;
    };
    let Ok(branch) = repo.find_branch(shorthand, git2::BranchType::Local) else {
        return Value::Null;
    };
    let Ok(upstream) = branch.upstream() else {
        return Value::Null;
    };
    let Some(upstream_oid) = upstream.get().target() else {
        return Value::Null;
    };
    match repo.graph_ahead_behind(local, upstream_oid) {
        Ok((ahead, behind)) => json!({"ahead": ahead, "behind": behind}),
        Err(_) => Value::Null,
    }
}

fn status_json(root: &Path) -> Result<Value> {
    let repo = open_repo(root)?;
    let (branch, detached, has_commits) = match repo.head() {
        Ok(head) if head.is_branch() => {
            (head.shorthand().unwrap_or("HEAD").to_string(), false, true)
        }
        Ok(head) => (
            head.target()
                .map(|oid| short_hash(oid))
                .unwrap_or_else(|| "HEAD".to_string()),
            true,
            true,
        ),
        // Unborn branch: HEAD names a branch with no commits yet.
        Err(_) => {
            let name = repo
                .find_reference("HEAD")
                .ok()
                .and_then(|r| {
                    r.symbolic_target()
                        .ok()
                        .flatten()
                        .map(|t| t.trim_start_matches("refs/heads/").to_string())
                })
                .unwrap_or_else(|| "main".to_string());
            (name, false, false)
        }
    };

    let mut options = git2::StatusOptions::new();
    options.include_untracked(true).recurse_untracked_dirs(true);
    let statuses = repo.statuses(Some(&mut options))?;
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in statuses.iter() {
        let Ok(path) = entry.path() else { continue };
        if entries.len() >= MAX_STATUS_ENTRIES {
            truncated = true;
            break;
        }
        entries.push(json!({"path": path, "status": porcelain_code(entry.status())}));
    }

    Ok(json!({
        "ok": true,
        "branch": branch,
        "detached": detached,
        "has_commits": has_commits,
        "upstream": ahead_behind_json(&repo),
        "clean": entries.is_empty(),
        "count": entries.len(),
        "truncated": truncated,
        "entries": entries,
    }))
}

// ── git_diff ──────────────────────────────────────────────────────────────────

fn append_capped(out: &mut String, truncated: &mut bool, text: &str) {
    if *truncated {
        return;
    }
    if out.len() + text.len() > MAX_DIFF_BYTES {
        *truncated = true;
        return;
    }
    out.push_str(text);
}

/// Render a diff as unified patch text. In `DiffFormat::Patch` mode libgit2 hands
/// every patch line to the callback — file headers, hunk headers and binary notices
/// included — but strips the leading origin character from content lines, so that is
/// restored here from the line's type. Deltas that produce no lines at all (mode-only
/// changes) never reach the callback and are named afterwards so nothing disappears
/// silently.
fn render_patch(diff: &git2::Diff) -> Result<(String, bool)> {
    let mut out = String::new();
    let mut truncated = false;
    let mut seen_files: HashSet<(String, String)> = HashSet::new();

    diff.print(git2::DiffFormat::Patch, |delta, _hunk, line| {
        let path_of = |file: git2::DiffFile<'_>| {
            file.path()
                .map(|p| to_posix(p))
                .unwrap_or_else(|| "<unknown>".to_string())
        };
        seen_files.insert((path_of(delta.old_file()), path_of(delta.new_file())));

        let prefix = match line.origin_value() {
            git2::DiffLineType::Context | git2::DiffLineType::ContextEOFNL => " ",
            git2::DiffLineType::Addition | git2::DiffLineType::AddEOFNL => "+",
            git2::DiffLineType::Deletion | git2::DiffLineType::DeleteEOFNL => "-",
            // File headers, hunk headers and binary notices arrive pre-formatted.
            _ => "",
        };
        append_capped(&mut out, &mut truncated, prefix);
        append_capped(
            &mut out,
            &mut truncated,
            &String::from_utf8_lossy(line.content()),
        );
        append_capped(&mut out, &mut truncated, "\n");
        true
    })?;

    for delta in diff.deltas() {
        if delta.status() == git2::Delta::Unmodified {
            continue;
        }
        let path_of = |file: git2::DiffFile<'_>| {
            file.path()
                .map(|p| to_posix(p))
                .unwrap_or_else(|| "<unknown>".to_string())
        };
        let key = (path_of(delta.old_file()), path_of(delta.new_file()));
        if !seen_files.contains(&key) {
            append_capped(
                &mut out,
                &mut truncated,
                &format!(
                    "diff --git a/{0} b/{1}\n(binary or mode-only change — no textual patch)\n",
                    key.0, key.1
                ),
            );
        }
    }

    if truncated {
        out.push_str(&format!(
            "\n... [diff truncated at {MAX_DIFF_BYTES} bytes]\n"
        ));
    }
    Ok((out, truncated))
}

fn diff_json(
    root: &Path,
    base: Option<&str>,
    target: Option<&str>,
    path: Option<&str>,
) -> Result<Value> {
    let repo = open_repo(root)?;
    ensure!(
        !(base.is_none() && target.is_some()),
        "`target` needs `base` as well."
    );

    let mut options = git2::DiffOptions::new();
    if let Some(filter) = path.map(str::trim).filter(|p| !p.is_empty()) {
        // The filter names a real path (globs are not accepted here); validating it
        // keeps `..` from widening the diff beyond the repository.
        let rel = validate_rel_path(filter)?;
        options.pathspec(to_posix(&rel));
    }

    let (diff, base_label, target_label) = match (
        base.map(str::trim).filter(|s| !s.is_empty()),
        target.map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (None, None) => {
            // Everything against HEAD: staged, unstaged and untracked.
            let head_tree = head_commit(&repo)
                .context("The repository has no commits yet; there is nothing to diff against.")?
                .tree()?;
            options.include_untracked(true);
            (
                repo.diff_tree_to_workdir_with_index(Some(&head_tree), Some(&mut options))?,
                "HEAD",
                "worktree",
            )
        }
        (Some(base), None) => {
            let tree = resolve_commit_tree(&repo, base)?;
            options.include_untracked(true);
            (
                repo.diff_tree_to_workdir_with_index(Some(&tree), Some(&mut options))?,
                base,
                "worktree",
            )
        }
        (Some(base), Some(target)) => {
            let old = resolve_commit_tree(&repo, base)?;
            let new = resolve_commit_tree(&repo, target)?;
            (
                repo.diff_tree_to_tree(Some(&old), Some(&new), Some(&mut options))?,
                base,
                target,
            )
        }
        (None, Some(_)) => unreachable!("guarded above"),
    };

    let stats = diff.stats()?;
    let (patch, truncated) = render_patch(&diff)?;
    Ok(json!({
        "ok": true,
        "base": base_label,
        "target": target_label,
        "path": path.map(str::trim).filter(|p| !p.is_empty()),
        "files_changed": stats.files_changed(),
        "insertions": stats.insertions(),
        "deletions": stats.deletions(),
        "truncated": truncated,
        "diff": patch,
    }))
}

// ── git_log ───────────────────────────────────────────────────────────────────

/// Format unix seconds as `YYYY-MM-DD HH:MM:SSZ` (Howard Hinnant's civil-from-days).
fn format_unix_utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02}Z",
        rest / 3600,
        (rest % 3600) / 60,
        rest % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if month <= 2 { year + 1 } else { year }, month, day)
}

fn log_json(root: &Path, limit: Option<i64>) -> Result<Value> {
    let repo = open_repo(root)?;
    let head = head_commit(&repo).context("The repository has no commits yet.")?;
    let limit = limit.unwrap_or(DEFAULT_LOG_LIMIT).clamp(1, MAX_LOG_LIMIT);

    let mut revwalk = repo.revwalk()?;
    revwalk.push(head.id())?;
    let mut commits = Vec::new();
    for oid in revwalk.take(limit as usize) {
        let commit = repo.find_commit(oid?)?;
        let author = commit.author();
        let name = author.name().unwrap_or("?");
        let email = author.email().unwrap_or("");
        commits.push(json!({
            "hash": commit.id().to_string(),
            "short_hash": short_hash(commit.id()),
            "author": if email.is_empty() { name.to_string() } else { format!("{name} <{email}>") },
            "date": format_unix_utc(commit.time().seconds()),
            "subject": commit.summary().ok().flatten().unwrap_or(""),
        }));
    }

    Ok(json!({"ok": true, "count": commits.len(), "commits": commits}))
}

// ── git_commit ────────────────────────────────────────────────────────────────

/// Walk `dir` yielding every file under it (recursively). Missing directories yield
/// nothing.
// The git tools operate on libgit2's real checkout (it reads `.git` directly and
// only works on a local repository), so staging and restoring worktree files needs
// real paths, not the project VFS.
#[allow(clippy::disallowed_methods)]
fn walk_files(dir: &Path, visit: &mut dyn FnMut(&Path)) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            walk_files(&path, visit);
        } else {
            visit(&path);
        }
    }
}

/// The repository-relative paths a scoped `paths` entry covers: the file itself, or
/// every file under a directory. A missing path yields nothing (the caller treats
/// that as a deletion to stage).
#[allow(clippy::disallowed_methods)] // real checkout; see `walk_files`
fn covered_files(workdir: &Path, rel: &Path) -> Vec<PathBuf> {
    let abs = workdir.join(rel);
    if abs.is_dir() {
        let mut out = Vec::new();
        walk_files(&abs, &mut |file| {
            if let Ok(relative) = file.strip_prefix(workdir) {
                out.push(relative.to_path_buf());
            }
        });
        out
    } else if abs.is_file() {
        vec![rel.to_path_buf()]
    } else {
        Vec::new()
    }
}

/// Stage one worktree file into an index by building its entry directly (the index
/// here is detached from the repository, so `Index::add_path` — which needs a
/// working directory — cannot be used). Stat data is zeroed; git only uses it as a
/// cache hint.
#[allow(clippy::disallowed_methods)] // real checkout; see `walk_files`
fn stage_workdir_file(
    index: &mut git2::Index,
    repo: &git2::Repository,
    workdir: &Path,
    rel: &Path,
) -> Result<()> {
    let abs = workdir.join(rel);
    let oid = repo
        .blob_path(&abs)
        .with_context(|| format!("could not read {}", to_posix(rel)))?;
    let metadata = std::fs::metadata(&abs)?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs().min(u32::MAX as u64) as i32)
        .unwrap_or(0);
    index.add(&git2::IndexEntry {
        ctime: git2::IndexTime::new(0, 0),
        mtime: git2::IndexTime::new(mtime, 0),
        dev: 0,
        ino: 0,
        mode: i32::from(git2::FileMode::Blob) as u32,
        uid: 0,
        gid: 0,
        file_size: metadata.len().min(u32::MAX as u64) as u32,
        id: oid,
        flags: 0,
        flags_extended: 0,
        path: to_posix(rel).into_bytes(),
    })?;
    Ok(())
}

/// Drop every entry at or under `rel` from an index (staging a deletion).
fn remove_index_prefix(index: &mut git2::Index, rel: &Path) -> Result<()> {
    let prefix = to_posix(rel);
    let needle = format!("{prefix}/");
    let doomed: Vec<Vec<u8>> = index
        .iter()
        .filter(|entry| {
            let path = String::from_utf8_lossy(&entry.path).into_owned();
            path == prefix || path.starts_with(&needle)
        })
        .map(|entry| entry.path.clone())
        .collect();
    for path in doomed {
        let text = String::from_utf8(path)?;
        index.remove(Path::new(&text), 0)?;
    }
    Ok(())
}

/// The tree a commit of `scoped` (`None`: every change) would record. The
/// commit and its approval preview both build it here, so they cannot differ.
/// `persist` writes the repository's own index for an unscoped commit; the
/// preview passes `false` and leaves the index on disk as it was.
fn commit_tree(
    repo: &git2::Repository,
    workdir: &Path,
    base_tree: Option<&git2::Tree>,
    scoped: Option<&[PathBuf]>,
    persist: bool,
) -> Result<git2::Oid> {
    let Some(rels) = scoped else {
        // Unscoped: stage every current change into the repository's real index
        // (like `git add -A`, honouring .gitignore) and commit that.
        let mut real = repo.index()?;
        real.add_all(["."], git2::IndexAddOption::DEFAULT, None)?;
        if persist {
            real.write()?;
        }
        return Ok(real.write_tree_to(repo)?);
    };

    // Build the committed tree in an index isolated from the repository's own, so a
    // path-scoped commit never sweeps up unrelated staged changes.
    let mut index = git2::Index::new()?;
    if let Some(tree) = base_tree {
        index.read_tree(tree)?;
    }
    for rel in rels {
        let covered = covered_files(workdir, rel);
        if covered.is_empty() {
            // Gone from the worktree: stage the deletion.
            remove_index_prefix(&mut index, rel)?;
        } else {
            for file in &covered {
                stage_workdir_file(&mut index, repo, workdir, file)?;
            }
        }
    }
    Ok(index.write_tree_to(repo)?)
}

/// Files listed on a `git_commit` approval card before the rest are only counted.
const MAX_PREVIEW_FILES: usize = 500;

/// What a `git_commit` call with these arguments would commit, as the text of
/// its approval card: the message, the scope and the changed files. A call that
/// cannot be previewed says why.
pub fn commit_preview(args: &Value) -> String {
    workspace_root()
        .and_then(|root| commit_preview_in(&root, args))
        .unwrap_or_else(|error| format!("Could not list what would be committed: {error:#}"))
}

fn commit_preview_in(root: &Path, args: &Value) -> Result<String> {
    let message = args
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    let paths: Option<Vec<String>> = match args.get("paths") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(serde_json::from_value(value.clone()).context("`paths` is not a list")?)
        }
    };
    let scoped = parse_paths(&paths)?;
    let repo = open_repo(root)?;
    let workdir = repo
        .workdir()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());
    let base_tree = head_commit(&repo).map(|head| head.tree()).transpose()?;
    let tree = commit_tree(
        &repo,
        &workdir,
        base_tree.as_ref(),
        scoped.as_deref(),
        false,
    )?;
    let tree = repo.find_tree(tree)?;
    let diff = repo.diff_tree_to_tree(base_tree.as_ref(), Some(&tree), None)?;

    let total = diff.deltas().len();
    let scope = match &paths {
        Some(paths) => format!("in: {}", paths.join(", ")),
        None => "every change in the repository (no paths given)".to_string(),
    };
    let mut lines = vec![
        format!("message: {}", message.lines().next().unwrap_or("")),
        format!("{total} file(s), {scope}"),
    ];
    for delta in diff.deltas().take(MAX_PREVIEW_FILES) {
        let code = match delta.status() {
            git2::Delta::Added => 'A',
            git2::Delta::Deleted => 'D',
            _ => 'M',
        };
        if let Some(path) = delta.new_file().path().or_else(|| delta.old_file().path()) {
            lines.push(format!("{code} {}", to_posix(path)));
        }
    }
    if total > MAX_PREVIEW_FILES {
        lines.push(format!("... and {} more", total - MAX_PREVIEW_FILES));
    }
    Ok(lines.join("\n"))
}

fn commit_json(root: &Path, message: String, paths: Option<Vec<String>>) -> Result<Value> {
    let message = message.trim().to_string();
    ensure!(!message.is_empty(), "A commit message is required.");
    let repo = open_repo(root)?;
    let workdir = repo
        .workdir()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());
    let scoped = parse_paths(&paths)?;

    let head = head_commit(&repo);
    let base_tree = head.as_ref().map(git2::Commit::tree).transpose()?;

    let tree_oid = commit_tree(&repo, &workdir, base_tree.as_ref(), scoped.as_deref(), true)?;

    if base_tree.as_ref().map(git2::Tree::id) == Some(tree_oid) {
        bail!("Nothing to commit — the selected changes are already at their committed state.");
    }

    let signature = match repo.signature() {
        Ok(signature) => signature,
        Err(_) => git2::Signature::now("Pulsar Agent", "agent@pulsar.local")
            .context("could not build a commit signature (no user.name/user.email configured)")?,
    };
    let tree = repo.find_tree(tree_oid)?;
    let parents: Vec<&git2::Commit> = head.iter().collect();
    let oid = repo
        .commit(
            Some("HEAD"),
            &signature,
            &signature,
            &message,
            &tree,
            &parents,
        )
        .context("could not create the commit")?;

    // Keep the repository's own index consistent with what was just committed for
    // the scoped paths, so `git_status` reports them clean afterwards. (The unscoped
    // mode already wrote the real index above.)
    if let Some(rels) = &scoped {
        if let Ok(mut real) = repo.index() {
            for rel in rels {
                let covered = covered_files(&workdir, rel);
                if covered.is_empty() {
                    let _ = remove_index_prefix(&mut real, rel);
                } else {
                    for file in &covered {
                        let _ = real.add_path(file);
                    }
                }
            }
            let _ = real.write();
        }
    }

    Ok(json!({
        "ok": true,
        "hash": oid.to_string(),
        "short_hash": short_hash(oid),
        "subject": message.lines().next().unwrap_or(""),
        "branch": repo.head().ok().and_then(|h| h.shorthand().ok().map(str::to_string)).unwrap_or_else(|| "HEAD".to_string()),
        "scope": match &scoped {
            Some(rels) => json!(rels.iter().map(|r| to_posix(r)).collect::<Vec<_>>()),
            None => json!("all changes"),
        },
    }))
}

// ── git_restore ───────────────────────────────────────────────────────────────

/// Collect every blob under `tree` (optionally below a prefix) as repo-relative
/// path → oid. Submodules and symlinks are reported in `skipped` instead: writing
/// them out as plain files would be wrong.
fn collect_tree_blobs(
    repo: &git2::Repository,
    tree: &git2::Tree<'_>,
    prefix: &str,
    out: &mut BTreeMap<String, git2::Oid>,
    skipped: &mut Vec<String>,
) -> Result<()> {
    for entry in tree.iter() {
        let Ok(name) = entry.name() else { continue };
        let rel = if prefix.is_empty() {
            name.to_string()
        } else {
            format!("{prefix}/{name}")
        };
        match entry.kind() {
            Some(git2::ObjectType::Tree) => {
                let subtree = repo.find_tree(entry.id())?;
                collect_tree_blobs(repo, &subtree, &rel, out, skipped)?;
            }
            Some(git2::ObjectType::Blob) if entry.filemode() != i32::from(git2::FileMode::Link) => {
                out.insert(rel, entry.id());
            }
            _ => skipped.push(rel),
        }
    }
    Ok(())
}

#[allow(clippy::disallowed_methods)] // real checkout; see `walk_files`
fn restore_json(root: &Path, reference: String, paths: Option<Vec<String>>) -> Result<Value> {
    let reference = reference.trim().to_string();
    ensure!(
        !reference.is_empty(),
        "A commit or ref to restore from is required."
    );
    let repo = open_repo(root)?;
    let workdir = repo
        .workdir()
        .map(PathBuf::from)
        .unwrap_or_else(|| root.to_path_buf());
    let scoped = parse_paths(&paths)?;

    let commit = repo
        .revparse_single(&reference)
        .with_context(|| format!("Unknown revision '{reference}'"))?
        .peel_to_commit()?;
    let target_tree = commit.tree()?;

    // The state to restore: every blob under the given prefixes (or the whole tree).
    let mut skipped: Vec<String> = Vec::new();
    let mut target: BTreeMap<String, git2::Oid> = BTreeMap::new();
    match &scoped {
        None => collect_tree_blobs(&repo, &target_tree, "", &mut target, &mut skipped)?,
        Some(rels) => {
            for rel in rels {
                let posix = to_posix(rel);
                match target_tree.get_path(rel) {
                    Ok(entry) if entry.kind() == Some(git2::ObjectType::Tree) => {
                        let subtree = repo.find_tree(entry.id())?;
                        collect_tree_blobs(&repo, &subtree, &posix, &mut target, &mut skipped)?;
                    }
                    Ok(entry) if entry.kind() == Some(git2::ObjectType::Blob) => {
                        if entry.filemode() == i32::from(git2::FileMode::Link) {
                            skipped.push(posix);
                        } else {
                            target.insert(posix, entry.id());
                        }
                    }
                    // A path the revision does not know contributes nothing here; the
                    // HEAD-vs-target comparison below then deletes it from the worktree,
                    // which is what rewinding an addition means.
                    _ => {}
                }
            }
        }
    }

    // The state a restore must undo: what HEAD tracks under the same prefixes. Files
    // that are tracked there but absent from the target are deleted; untracked files
    // are never touched.
    let mut current: BTreeMap<String, git2::Oid> = BTreeMap::new();
    if let Some(head) = head_commit(&repo) {
        let head_tree = head.tree()?;
        match &scoped {
            None => collect_tree_blobs(&repo, &head_tree, "", &mut current, &mut Vec::new())?,
            Some(rels) => {
                for rel in rels {
                    if let Ok(entry) = head_tree.get_path(rel) {
                        if entry.kind() == Some(git2::ObjectType::Tree) {
                            let subtree = repo.find_tree(entry.id())?;
                            collect_tree_blobs(
                                &repo,
                                &subtree,
                                &to_posix(rel),
                                &mut current,
                                &mut Vec::new(),
                            )?;
                        } else if entry.kind() == Some(git2::ObjectType::Blob) {
                            current.insert(to_posix(rel), entry.id());
                        }
                    }
                }
            }
        }
    }

    let mut restored = 0usize;
    let mut unchanged = 0usize;
    for (rel, oid) in &target {
        let content = repo.find_blob(*oid)?.content().to_vec();
        let abs = workdir.join(Path::new(rel));
        if std::fs::read(&abs).is_ok_and(|existing| existing == content) {
            unchanged += 1;
            continue;
        }
        if let Some(parent) = abs.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("could not create {}", parent.display()))?;
        }
        std::fs::write(&abs, &content)
            .with_context(|| format!("could not write {}", to_posix(Path::new(rel))))?;
        restored += 1;
    }

    let mut deleted = 0usize;
    for rel in current.keys().filter(|rel| !target.contains_key(*rel)) {
        let abs = workdir.join(Path::new(rel));
        if abs.is_file() && std::fs::remove_file(&abs).is_ok() {
            deleted += 1;
        }
    }

    Ok(json!({
        "ok": true,
        "reference": reference,
        "commit": short_hash(commit.id()),
        "scope": match &scoped {
            Some(rels) => json!(rels.iter().map(|r| to_posix(r)).collect::<Vec<_>>()),
            None => json!("whole tree"),
        },
        "restored": restored,
        "deleted": deleted,
        "unchanged": unchanged,
        "skipped": skipped,
        "note": "The working tree now holds the revision's content; untracked files were left alone and nothing was committed. Use git_commit to keep this state or leave it for review.",
    }))
}

// ── tool entry points ─────────────────────────────────────────────────────────

#[tool(category = "git")]
/// Show the git state of the workspace repository: current branch, ahead/behind against upstream when one is configured, and a short-status list of every change (porcelain `XY` codes; `??` means untracked). Use it before and after edits to see what the working tree holds.
pub fn git_status() -> Result<Value> {
    status_json(&workspace_root()?)
}

#[tool(category = "git")]
/// Show a unified diff from the repository. With no arguments it diffs everything against HEAD (staged, unstaged and untracked); with `base` it diffs that commit/ref/branch against the working tree; with both `base` and `target` it diffs between those two revisions. Output is capped at 128 KB with a truncation notice.
///
/// # Arguments
/// - `base` - commit, branch or ref to diff from. Omit to diff against HEAD.
/// - `target` - second revision to diff to; requires `base`. Omit to diff against the working tree.
/// - `path` - optional path filter relative to the repository root (a real path, not a glob).
pub fn git_diff(
    base: Option<String>,
    target: Option<String>,
    path: Option<String>,
) -> Result<Value> {
    diff_json(
        &workspace_root()?,
        base.as_deref(),
        target.as_deref(),
        path.as_deref(),
    )
}

#[tool(category = "git")]
/// List recent commits on the current branch (hash, author, date, subject), newest first. Use it to find an earlier commit to restore with git_restore.
///
/// # Arguments
/// - `limit` - how many commits to return (default 10, max 100).
pub fn git_log(limit: Option<i64>) -> Result<Value> {
    log_json(&workspace_root()?, limit)
}

#[tool(category = "git")]
/// Commit file changes to the repository with your own descriptive message — this is how completed units of work are checkpointed. With `paths`, only those paths (files or directories, relative to the repository root) are staged and committed; everything else in the working tree stays untouched. Without `paths`, ALL current changes are staged and committed (like `git add -A` plus commit), so pass `paths` whenever the change spans areas that should stay separate. The message you write becomes the commit subject — name what changed, not "update".
///
/// # Arguments
/// - `message` - the commit message; its first line is the subject. Write it yourself, describing what changed.
/// - `paths` - optional list of files or directories to scope the commit to. Omit to commit all current changes.
pub fn git_commit(message: String, paths: Option<Vec<String>>) -> Result<Value> {
    commit_json(&workspace_root()?, message, paths)
}

#[tool(category = "git")]
/// Restore files to their state at a commit, branch or ref (e.g. "HEAD~2" or a hash from git_log). DESTRUCTIVE by design: working-tree content under the given paths is overwritten with the revision's content, and files added since that revision are deleted. Untracked files are left alone; nothing is committed — follow up with git_commit or leave it for review. This tool asks the user before running.
///
/// # Arguments
/// - `reference` - commit hash, branch or ref to restore from (e.g. "HEAD~1").
/// - `paths` - optional files/directories to restore, relative to the repository root. Omit to restore the whole tree.
pub fn git_restore(reference: String, paths: Option<Vec<String>>) -> Result<Value> {
    restore_json(&workspace_root()?, reference, paths)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A fresh temporary git repository with a local identity configured (so the
    /// commit signature never depends on the machine's global gitconfig). Removed
    /// on drop.
    struct TempRepo {
        dir: PathBuf,
    }

    impl TempRepo {
        fn new() -> Self {
            static COUNTER: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "agent_chat_tools_git_{}_{})",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let mut options = git2::RepositoryInitOptions::new();
            options.initial_head("main");
            let repo = git2::Repository::init_opts(&dir, &options).unwrap();
            let mut config = repo.config().unwrap();
            config.set_str("user.name", "Test").unwrap();
            config.set_str("user.email", "test@example.com").unwrap();
            Self { dir }
        }

        fn write(&self, rel: &str, content: &str) {
            let path = self.dir.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        }

        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.dir.join(rel)).unwrap()
        }

        /// Commit everything through the tool under test (integration-style).
        fn commit_all(&self, message: &str) -> Value {
            commit_json(&self.dir, message.to_string(), None).unwrap()
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn not_a_repository_is_an_actionable_error() {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "agent_chat_tools_nogit_{}_{})",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let error = status_json(&dir).unwrap_err().to_string();
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(error.contains("not a git repository"), "got: {error}");
    }

    #[test]
    fn validate_rel_path_refuses_escapes_and_absolute() {
        assert_eq!(
            validate_rel_path("src/main.rs").unwrap(),
            Path::new("src/main.rs")
        );
        assert!(validate_rel_path("../escape").is_err());
        assert!(validate_rel_path("/absolute/path").is_err());
        assert!(validate_rel_path("").is_err());
    }

    #[test]
    fn status_reports_branch_and_changes() {
        let repo = TempRepo::new();
        // Unborn branch: no commits yet, one untracked file.
        repo.write("a.txt", "one");
        let status = status_json(&repo.dir).unwrap();
        assert_eq!(status["branch"], "main");
        assert_eq!(status["has_commits"], false);
        assert_eq!(status["clean"], false);
        assert_eq!(status["entries"][0]["path"], "a.txt");
        assert_eq!(status["entries"][0]["status"], "??");

        repo.commit_all("initial checkpoint");
        let status = status_json(&repo.dir).unwrap();
        assert_eq!(status["has_commits"], true);
        assert_eq!(status["clean"], true);

        repo.write("a.txt", "two");
        repo.write("b.txt", "new");
        let status = status_json(&repo.dir).unwrap();
        let entries: Vec<(String, String)> = status["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["path"].as_str().unwrap().to_string(),
                    e["status"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert!(
            entries.contains(&("a.txt".into(), ".M".into())),
            "{entries:?}"
        );
        assert!(
            entries.contains(&("b.txt".into(), "??".into())),
            "{entries:?}"
        );
    }

    #[test]
    fn commit_scopes_to_given_paths() {
        let repo = TempRepo::new();
        repo.write("a.txt", "one");
        repo.write("b.txt", "one");
        repo.commit_all("initial");

        repo.write("a.txt", "two");
        repo.write("b.txt", "two");
        repo.write("c.txt", "unrelated");

        let result = commit_json(
            &repo.dir,
            "update a only".into(),
            Some(vec!["a.txt".into()]),
        )
        .unwrap();
        assert_eq!(result["subject"], "update a only");
        assert_eq!(result["scope"][0], "a.txt");

        // Only a.txt landed in the commit; b/c are still pending.
        let status = status_json(&repo.dir).unwrap();
        let entries: Vec<(String, String)> = status["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["path"].as_str().unwrap().to_string(),
                    e["status"].as_str().unwrap().to_string(),
                )
            })
            .collect();
        assert!(
            entries.contains(&("b.txt".into(), ".M".into())),
            "{entries:?}"
        );
        assert!(
            entries.contains(&("c.txt".into(), "??".into())),
            "{entries:?}"
        );
        assert!(!entries.iter().any(|(p, _)| p == "a.txt"), "{entries:?}");

        // The committed tree holds a=two and the old b=one.
        let open = git2::Repository::open(&repo.dir).unwrap();
        let head = open.head().unwrap();
        let commit = head.peel_to_commit().unwrap();
        let entry = commit.tree().unwrap().get_path(Path::new("b.txt")).unwrap();
        let blob = open.find_blob(entry.id()).unwrap();
        assert_eq!(blob.content(), b"one");

        // Committing the same state again is refused, not an empty commit.
        let error = commit_json(&repo.dir, "again".into(), Some(vec!["a.txt".into()]))
            .unwrap_err()
            .to_string();
        assert!(error.contains("Nothing to commit"), "got: {error}");
    }

    #[test]
    fn commit_preview_lists_what_the_commit_takes_and_leaves_the_index() {
        let repo = TempRepo::new();
        repo.write("a.txt", "one");
        repo.write("sub/b.txt", "one");
        repo.commit_all("initial");

        repo.write("a.txt", "two");
        std::fs::remove_file(repo.dir.join("sub/b.txt")).unwrap();
        repo.write("new.txt", "fresh");
        let before = status_json(&repo.dir).unwrap();

        // No paths: every change.
        let all = commit_preview_in(&repo.dir, &json!({ "message": "wip\n\nbody" })).unwrap();
        assert!(
            all.starts_with("message: wip\n3 file(s), every change"),
            "{all}"
        );
        for line in ["M a.txt", "D sub/b.txt", "A new.txt"] {
            assert!(all.lines().any(|l| l == line), "{line} missing from {all}");
        }
        // Scoped: only those.
        let one =
            commit_preview_in(&repo.dir, &json!({ "message": "m", "paths": ["a.txt"] })).unwrap();
        assert!(one.contains("1 file(s), in: a.txt"), "{one}");
        assert!(one.contains("M a.txt") && !one.contains("new.txt"), "{one}");

        // Previewing staged and committed nothing.
        assert_eq!(status_json(&repo.dir).unwrap(), before);
    }

    #[test]
    fn commit_all_stages_everything_including_deletions() {
        let repo = TempRepo::new();
        repo.write("a.txt", "one");
        repo.write("sub/b.txt", "one");
        repo.commit_all("initial");

        repo.write("a.txt", "two");
        std::fs::remove_file(repo.dir.join("sub/b.txt")).unwrap();
        repo.write("new.txt", "fresh");

        let result = commit_json(&repo.dir, "everything".into(), None).unwrap();
        assert_eq!(result["scope"], "all changes");
        let status = status_json(&repo.dir).unwrap();
        assert_eq!(status["clean"], true, "{status}");
    }

    #[test]
    fn diff_covers_workdir_and_revisions_with_filter() {
        let repo = TempRepo::new();
        repo.write("a.txt", "one\n");
        repo.commit_all("first");
        repo.write("a.txt", "two\n");
        repo.write("b.txt", "keep\n");
        let second = commit_json(&repo.dir, "second".into(), None).unwrap();
        let first_hash = log_json(&repo.dir, Some(10)).unwrap()["commits"][1]["hash"]
            .as_str()
            .unwrap()
            .to_string();

        // Worktree vs HEAD.
        repo.write("a.txt", "three\n");
        let diff = diff_json(&repo.dir, None, None, None).unwrap();
        assert!(diff["diff"].as_str().unwrap().contains("+three"), "{diff}");
        assert_eq!(diff["base"], "HEAD");

        // Between two revisions: unfiltered lists both files, the filter narrows to one.
        let diff = diff_json(
            &repo.dir,
            Some(&first_hash),
            Some(second["hash"].as_str().unwrap()),
            None,
        )
        .unwrap();
        let text = diff["diff"].as_str().unwrap();
        assert!(text.contains("a.txt") && text.contains("b.txt"), "{text}");

        let filtered = diff_json(
            &repo.dir,
            Some(&first_hash),
            Some(second["hash"].as_str().unwrap()),
            Some("a.txt"),
        )
        .unwrap();
        let text = filtered["diff"].as_str().unwrap();
        assert!(text.contains("a.txt"));
        assert!(!text.contains("b.txt"), "{text}");

        // Unknown revision is an error, not a panic.
        assert!(diff_json(&repo.dir, Some("no-such-ref"), None, None).is_err());
    }

    #[test]
    fn log_lists_newest_first_with_limit() {
        let repo = TempRepo::new();
        for i in 0..3 {
            repo.write("a.txt", &format!("v{i}"));
            repo.commit_all(&format!("commit {i}"));
        }
        let log = log_json(&repo.dir, Some(2)).unwrap();
        assert_eq!(log["count"], 2);
        assert_eq!(log["commits"][0]["subject"], "commit 2");
        assert_eq!(log["commits"][1]["subject"], "commit 1");
        let date = log["commits"][0]["date"].as_str().unwrap();
        assert!(date.ends_with('Z') && date.len() == 20, "{date}");

        // Limit clamps into range.
        assert_eq!(log_json(&repo.dir, Some(0)).unwrap()["count"], 1);
    }

    #[test]
    fn restore_reverts_files_and_deletes_added_ones() {
        let repo = TempRepo::new();
        repo.write("a.txt", "one");
        repo.commit_all("first");
        let first = log_json(&repo.dir, Some(1)).unwrap()["commits"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();

        repo.write("a.txt", "two");
        repo.write("added.txt", "gone after restore");
        commit_json(&repo.dir, "second".into(), None).unwrap();

        let result = restore_json(
            &repo.dir,
            first,
            Some(vec!["a.txt".into(), "added.txt".into()]),
        )
        .unwrap();
        assert_eq!(result["restored"], 1);
        assert_eq!(result["deleted"], 1);
        assert_eq!(repo.read("a.txt"), "one");
        assert!(!repo.dir.join("added.txt").exists());

        // Unknown ref is an error.
        assert!(restore_json(&repo.dir, "no-such-ref".into(), None).is_err());
    }

    #[test]
    fn restore_whole_tree_reaches_commit_state() {
        let repo = TempRepo::new();
        repo.write("a.txt", "one");
        repo.commit_all("first");
        let first = log_json(&repo.dir, Some(1)).unwrap()["commits"][0]["hash"]
            .as_str()
            .unwrap()
            .to_string();

        repo.write("a.txt", "two");
        repo.write("b.txt", "extra");
        commit_json(&repo.dir, "second".into(), None).unwrap();

        let result = restore_json(&repo.dir, first, None).unwrap();
        assert_eq!(result["scope"], "whole tree");
        assert_eq!(repo.read("a.txt"), "one");
        // b.txt was committed after `first`, so a whole-tree restore deletes it.
        assert!(!repo.dir.join("b.txt").exists());
    }

    #[test]
    fn format_unix_utc_matches_known_instants() {
        assert_eq!(format_unix_utc(0), "1970-01-01 00:00:00Z");
        assert_eq!(format_unix_utc(1_700_000_000), "2023-11-14 22:13:20Z");
    }
}
