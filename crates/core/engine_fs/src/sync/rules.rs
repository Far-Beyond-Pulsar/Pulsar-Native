//! What never travels, and which paths a peer may name.
//!
//! One list for the whole engine: build output, version control, caches,
//! editor-local files and secrets. The project's `.gitignore` files add to it.
//! Nothing here can be overridden by a peer: an ignored or malformed path is
//! neither served nor written.

use std::path::Path;
use std::sync::Arc;

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use crate::providers::UNINDEXED_DIRS;

const MAX_PATH: usize = 1024;
const MAX_COMPONENT: usize = 255;

/// Folders never synced, besides [`UNINDEXED_DIRS`].
const IGNORED_DIRS: &[&str] = &[
    ".vs",
    ".idea",
    ".vscode",
    ".ssh",
    ".aws",
    ".gnupg",
    ".azure",
    ".kube",
    ".docker",
    "__pycache__",
];

/// What of `.pulsar/` belongs to the project rather than to one machine.
const SHARED_PULSAR: &[&str] = &[
    "project",
    "plugin",
    "asset_ids.json",
    "import_db.json",
    "import_options.json",
    "build_configurations.toml",
    "texture_groups.json",
    "engine.toml",
];

/// Names that hold credentials (compared lower case).
fn is_secret(name: &str) -> bool {
    const EXACT: &[&str] = &[
        "credentials",
        "credentials.json",
        ".netrc",
        "_netrc",
        ".npmrc",
        ".pypirc",
        ".git-credentials",
        "settings.local.json",
        "content.key",
        "secrets",
        ".htpasswd",
    ];
    const SUFFIX: &[&str] = &[
        ".pem",
        ".key",
        ".p12",
        ".pfx",
        ".jks",
        ".keystore",
        ".ppk",
        ".mobileprovision",
        ".env",
    ];
    const PREFIX: &[&str] = &[
        "id_rsa",
        "id_dsa",
        "id_ecdsa",
        "id_ed25519",
        "secrets.",
        "service-account",
        "client_secret",
    ];
    if name.starts_with(".env.") {
        return !matches!(name, ".env.example" | ".env.sample" | ".env.template");
    }
    EXACT.contains(&name)
        || SUFFIX.iter().any(|s| name.ends_with(s))
        || PREFIX.iter().any(|p| name.starts_with(p))
}

fn is_junk(name: &str) -> bool {
    matches!(name, ".ds_store" | "thumbs.db" | "desktop.ini")
        || name.ends_with(".tmp")
        || name.ends_with(".swp")
        || name.ends_with('~')
}

/// Whether `path` is a plain project-relative path that is safe to create on
/// every platform: forward slashes, no `.`/`..`, no drive or stream, no
/// Windows device or short (8.3) names.
pub fn check_path(path: &str) -> Result<(), &'static str> {
    if path.is_empty() || path.len() > MAX_PATH {
        return Err("empty or too long");
    }
    for component in path.split('/') {
        if component.is_empty() || component.len() > MAX_COMPONENT {
            return Err("absolute, or a bad component length");
        }
        if component == "." || component == ".." {
            return Err("not a plain path");
        }
        if component
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'))
        {
            return Err("a character no path may hold");
        }
        if component.ends_with('.') || component.ends_with(' ') {
            return Err("ends in a dot or space");
        }
        let stem = component
            .split('.')
            .next()
            .unwrap_or(component)
            .trim_end()
            .to_ascii_uppercase();
        let numbered = |p: &str| {
            stem.strip_prefix(p)
                .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
        };
        if matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
            || numbered("COM")
            || numbered("LPT")
        {
            return Err("a device name");
        }
        // `GIT~1` names `.git` on NTFS: refuse the short-name form.
        if let Some((head, tail)) = stem.split_once('~') {
            if head.len() <= 6 && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) {
                return Err("a short (8.3) name");
            }
        }
    }
    Ok(())
}

/// The central list plus the `.gitignore` files known so far.
#[derive(Clone, Default)]
pub struct Rules {
    /// Folder (`""` for the root) to its `.gitignore`, outermost first.
    layers: Vec<(String, Arc<Gitignore>)>,
}

impl Rules {
    /// With `gitignore` (the text of the root `.gitignore`).
    pub fn new(gitignore: &str) -> Self {
        let mut rules = Self::default();
        rules.set("", gitignore);
        rules
    }

    /// `gitignore` is now the `.gitignore` of `folder`.
    pub fn set(&mut self, folder: &str, gitignore: &str) {
        let mut builder = GitignoreBuilder::new("");
        for line in gitignore.lines() {
            // A line it cannot parse ignores nothing.
            let _ = builder.add_line(None, line);
        }
        let matcher = Arc::new(builder.build().unwrap_or_else(|_| Gitignore::empty()));
        self.layers.retain(|(at, _)| at != folder);
        let at = self
            .layers
            .partition_point(|(f, _)| f.len() <= folder.len());
        self.layers.insert(at, (folder.to_owned(), matcher));
    }

    /// Forget every `.gitignore` but the root's.
    pub fn keep_root_only(&mut self) {
        self.layers.retain(|(folder, _)| folder.is_empty());
    }

    /// Git's rule: a folder ignored takes all below it, and among the files
    /// that speak of a path the deepest wins.
    fn gitignored(&self, path: &str, is_dir: bool) -> bool {
        let ends = path
            .match_indices('/')
            .map(|(i, _)| (i, true))
            .chain([(path.len(), is_dir)]);
        for (end, folder) in ends {
            let part = &path[..end];
            for (at, matcher) in self.layers.iter().rev() {
                let below = if at.is_empty() {
                    Some(part)
                } else {
                    part.strip_prefix(at.as_str())
                        .and_then(|r| r.strip_prefix('/'))
                };
                let Some(below) = below else { continue };
                let verdict = matcher.matched(Path::new(below), folder);
                if verdict.is_ignore() {
                    return true;
                }
                if verdict.is_whitelist() {
                    break;
                }
            }
        }
        false
    }

    /// Whether `path` (relative, `/` separated) stays on this machine.
    pub fn ignored(&self, path: &str, is_dir: bool) -> bool {
        let mut parts = path.split('/').peekable();
        let mut depth = 0;
        let mut pulsar = false;
        while let Some(part) = parts.next() {
            let name = part.to_ascii_lowercase();
            let folder = parts.peek().is_some() || is_dir;
            if folder
                && (UNINDEXED_DIRS.contains(&name.as_str())
                    || IGNORED_DIRS.contains(&name.as_str()))
            {
                return true;
            }
            if is_secret(&name) || (!folder && is_junk(&name)) {
                return true;
            }
            // An on-disk `plugins/` is shadowed by the virtual plugin folders.
            if depth == 0 && folder && name == "plugins" {
                return true;
            }
            // `.pulsar/`: only the shared settings and records.
            if depth == 1 && pulsar && !SHARED_PULSAR.contains(&name.as_str()) {
                return true;
            }
            pulsar |= depth == 0 && name == ".pulsar";
            depth += 1;
        }
        !pulsar && self.gitignored(path, is_dir)
    }

    /// A file a peer named: well formed and not ignored.
    pub fn allows(&self, path: &str) -> bool {
        check_path(path).is_ok() && !self.ignored(path, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hostile_paths_are_refused() {
        for path in [
            "",
            "/etc/passwd",
            "C:/x",
            "a/../b",
            "..",
            "a//b",
            "a\\b",
            "f.txt:ads",
            "nul",
            "a/COM1.txt",
            "GIT~1/hooks/pre-commit",
            "a./b",
            "a /b",
            "x\0y",
        ] {
            assert!(check_path(path).is_err(), "{path:?}");
        }
        for path in [
            "src/lib.rs",
            "assets/a b.mesh",
            "file~old.txt",
            "company/nullable.rs",
        ] {
            assert!(check_path(path).is_ok(), "{path:?}");
        }
    }

    #[test]
    fn nested_gitignore_files_add_and_take_back() {
        let mut rules = Rules::new("*.log\nout/\n");
        rules.set("a/b", "!keep.log\n/local.txt\ncache/\n");
        for path in [
            "x.log",
            "a/b/x.log",
            "a/b/local.txt",
            "a/b/c/cache/f",
            "out/f",
            "a/b/out/keep.log",
        ] {
            assert!(!rules.allows(path), "{path}");
        }
        for path in [
            "a/b/keep.log",
            "local.txt",
            "a/b/c/local.txt",
            "a/cache/f",
            "a/bc/f",
        ] {
            assert!(rules.allows(path), "{path}");
        }
        rules.keep_root_only();
        assert!(rules.allows("a/b/local.txt"));
    }

    #[test]
    fn secrets_and_build_output_never_travel() {
        let rules = Rules::new("private/\n*.secretdata\n");
        for path in [
            ".env",
            "a/.env.local",
            "prod.env",
            "keys/server.pem",
            "id_rsa",
            ".git/config",
            ".GIT/config",
            "target/debug/x",
            ".pulsar/cache/x",
            ".pulsar/content.key",
            ".pulsar/editor.lock",
            ".pulsar/multiplayer_settings.toml",
            ".pulsar/trash/x",
            "private/notes",
            "a.secretdata",
            ".ssh/known_hosts",
            "plugins/Pulsar/a",
            "x.tmp",
        ] {
            assert!(!rules.allows(path), "{path:?}");
        }
        for path in [
            "src/main.rs",
            ".env.example",
            ".pulsar/asset_ids.json",
            ".pulsar/project/a.toml",
            ".gitignore",
        ] {
            assert!(rules.allows(path), "{path:?}");
        }
    }
}
