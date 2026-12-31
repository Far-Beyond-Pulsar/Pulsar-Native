//! Names that end up in paths and addresses, checked before they get there.

use engine_fs::sync::rules::check_path;

use crate::{refused, Result};

const MAX_ID: usize = 64;

/// A package id is a folder name under `plugins/` and `.pulsar/packages/` on
/// every platform, so it is lower case ASCII: two ids can never be one folder
/// on a case-insensitive disk.
pub fn check_package_id(id: &str) -> Result<()> {
    let bad = |why: &str| refused(format!("`{id}` is not a package id: {why}"));
    if id.is_empty() || id.len() > MAX_ID {
        return bad("it must have 1 to 64 characters");
    }
    for part in id.split('.') {
        let allowed =
            |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_';
        if part.is_empty() || !part.chars().all(allowed) || part.starts_with('-') {
            return bad("use lower case letters, digits, `-` and `_`, in parts separated by dots");
        }
    }
    if id == "pulsar" || id.starts_with("pulsar.") {
        return bad("ids starting `pulsar.` belong to the engine");
    }
    if id == engine_fs::virtual_fs::PACKAGE_LIST_NAME {
        return bad("that name is the engine's");
    }
    if let Err(why) = check_path(id) {
        return bad(why);
    }
    Ok(())
}

/// A repository on GitHub. Only `owner` and `name` are ever kept: the address
/// is made here, so a project or a package cannot name another host or scheme.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitHubRepo {
    pub owner: String,
    pub name: String,
}

impl GitHubRepo {
    /// `owner/repository`, or `https://github.com/owner/repository`.
    pub fn parse(text: &str) -> Result<Self> {
        let bad = || {
            refused(format!(
                "`{text}` is not a GitHub repository: write `owner/repository` or its https://github.com address"
            ))
        };
        let path = text.strip_prefix("https://github.com/").unwrap_or(text);
        let path = path.strip_suffix('/').unwrap_or(path);
        let path = path.strip_suffix(".git").unwrap_or(path);
        let Some((owner, name)) = path.split_once('/') else {
            return bad();
        };
        let owner_ok = !owner.is_empty()
            && owner.len() <= 39
            && !owner.starts_with('-')
            && owner.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
        let name_ok = !name.is_empty()
            && name.len() <= 100
            && name != "."
            && name != ".."
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        if !owner_ok || !name_ok {
            return bad();
        }
        Ok(Self {
            owner: owner.to_owned(),
            name: name.to_owned(),
        })
    }

    pub(crate) fn url(&self) -> String {
        format!("https://github.com/{}/{}.git", self.owner, self.name)
    }

    /// The same repository however it was typed (GitHub ignores case).
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.owner.eq_ignore_ascii_case(&other.owner) && self.name.eq_ignore_ascii_case(&other.name)
    }
}

impl std::fmt::Display for GitHubRepo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.owner, self.name)
    }
}

/// A full commit id in lower case.
pub(crate) fn is_commit(text: &str) -> bool {
    text.len() == 40
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// A folder inside a repository or a package.
pub(crate) fn check_folder(folder: &str) -> Result<()> {
    if let Err(why) = check_path(folder) {
        return refused(format!(
            "`{folder}` is not a folder inside the package: {why}"
        ));
    }
    if folder
        .split('/')
        .any(|part| part.eq_ignore_ascii_case(".git"))
    {
        return refused(format!("`{folder}` is inside `.git`"));
    }
    Ok(())
}

/// The folder of a `path` package, relative to its project. Where the engine
/// keeps its own files, and where code is built from, cannot be one: a package
/// there could be written to by whatever writes its content.
pub(crate) fn check_local_path(path: &str) -> Result<()> {
    check_folder(path)?;
    let first = path.split('/').next().unwrap_or(path);
    let kept = ["plugins", "extensions", "src", "target"];
    if first.starts_with('.') || kept.iter().any(|name| first.eq_ignore_ascii_case(name)) {
        return refused(format!(
            "`{path}` cannot hold a package: use a folder such as `packages/<id>`"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_is_forty_lower_case_hex_digits() {
        let commit = "0123456789abcdef0123456789abcdef01234567";
        assert!(is_commit(commit));
        let (long, short) = (format!("{commit}0"), &commit[1..]);
        let (upper, other) = (commit.to_uppercase(), commit.replace('f', "g"));
        let below = commit.replace('a', "`");
        for text in ["", "main", &long, short, &upper, &other, &below] {
            assert!(!is_commit(text), "{text:?}");
        }
    }

    #[test]
    fn ids_that_could_leave_their_folder_are_refused() {
        for id in [
            "",
            ".",
            "..",
            "a..b",
            ".a",
            "a.",
            "A.b",
            "a/b",
            "a\\b",
            "c:",
            "con",
            "nul.x",
            "lpt1.pack",
            "pulsar",
            "pulsar.more",
            "-a",
            "a b",
            "a~1",
        ] {
            assert!(check_package_id(id).is_err(), "{id:?}");
        }
        for id in ["acme.rocks", "me-2.pack_1", "solo"] {
            assert!(check_package_id(id).is_ok(), "{id:?}");
        }
    }

    #[test]
    fn only_github_over_https_is_a_repository() {
        for text in [
            "http://github.com/a/b",
            "git@github.com:a/b.git",
            "https://example.com/a/b",
            "ssh://github.com/a/b",
            "file:///tmp/x",
            "a",
            "a/..",
            "a/b/c",
            "../b",
            "a@host/b",
        ] {
            assert!(GitHubRepo::parse(text).is_err(), "{text:?}");
        }
        for text in [
            "acme/pulsar-pack",
            "https://github.com/acme/pulsar-pack.git/",
        ] {
            assert!(GitHubRepo::parse(text).is_ok(), "{text:?}");
        }
        assert_eq!(
            GitHubRepo::parse("https://github.com/acme/x.git")
                .unwrap()
                .url(),
            "https://github.com/acme/x.git"
        );
    }

    #[test]
    fn only_a_full_lower_case_id_is_a_commit() {
        assert!(is_commit(&"0123456789abcdef".repeat(3)[..40]));
        for other in [
            "a".repeat(39),
            "a".repeat(41),
            "A".repeat(40),
            "g".repeat(40),
            "main".to_owned(),
        ] {
            assert!(!is_commit(&other), "{other}");
        }
    }
}
