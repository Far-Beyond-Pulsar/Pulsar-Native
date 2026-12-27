//! What a package may hold. Everything here runs before a byte of the package
//! reaches the project.

use std::collections::BTreeMap;

use engine_fs::sync::rules::check_path;
use pulsar_language::LanguageRegistry;
use unicode_normalization::UnicodeNormalization;

use crate::{refused, Result};

/// The most a package may bring.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub files: usize,
    pub file_bytes: u64,
    pub package_bytes: u64,
    /// All of a project's packages together.
    pub project_bytes: u64,
    /// What one fetch may download.
    pub fetch_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        const MIB: u64 = 1024 * 1024;
        const GIB: u64 = 1024 * MIB;
        Self {
            files: 100_000,
            // A file is held in memory while it is written; GitHub takes no
            // plain file over 100 MB anyway.
            file_bytes: 256 * MIB,
            package_bytes: 4 * GIB,
            project_bytes: 16 * GIB,
            fetch_bytes: 4 * GIB,
        }
    }
}

/// Native code, programs, scripts and shader source, by extension.
const CODE_EXTENSIONS: &[&str] = &[
    "rs", "c", "cc", "cpp", "cxx", "h", "hpp", "cs", "go", "zig", "swift", "kt", "java", "jar",
    "dll", "so", "dylib", "exe", "com", "msi", "scr", "sys", "lib", "a", "o", "node", "wasm",
    "pvm", "appimage", "ts", "tsx", "mts", "cts", "js", "jsx", "mjs", "cjs", "py", "pyc", "pyw",
    "lua", "rb", "pl", "php", "rhai", "sh", "bash", "zsh", "fish", "bat", "cmd", "ps1", "psm1",
    "vbs", "wsf", "wgsl", "hlsl", "glsl", "metal", "spv",
];

/// Files that make a folder something to build.
const BUILD_FILES: &[&str] = &[
    "cargo.toml",
    "cargo.lock",
    "build.rs",
    "pulsar-plugin.toml",
    "rust-toolchain",
    "rust-toolchain.toml",
    "makefile",
    "cmakelists.txt",
];

/// Files and extensions that a file manager acts on by itself or on a double
/// click: a shortcut or folder setting can make Windows sign in to a server it
/// names.
const SYSTEM_FILES: &[&str] = &["desktop.ini", "autorun.inf"];
const SYSTEM_EXTENSIONS: &[&str] = &[
    "lnk",
    "url",
    "scf",
    "library-ms",
    "searchconnector-ms",
    "reg",
    "hta",
    "jse",
    "vbe",
    "cpl",
    "msc",
    "ocx",
    "ps1xml",
    "command",
    "desktop",
    // Shortcuts and searches that name a server.
    "website",
    "search-ms",
    "settingcontent-ms",
    "appref-ms",
    "theme",
    "themepack",
    // Run on a double click.
    "pif",
    "chm",
    "ws",
    "wsh",
    "msp",
    "msix",
    "appx",
    "appinstaller",
    "diagcab",
];

/// Characters that are not seen: a name with one looks like another name, and
/// some macOS file systems ignore them when they compare names.
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// What a class folder may hold in a package. A list of what is allowed, so
/// that no language's script, whatever its file is called, gets in: the
/// engine does not have to know the languages for this.
const CLASS_DATA: &[&str] = &["class.json", "prefab.json"];
const CLASS_PICTURES: &[&str] = &["png", "jpg", "jpeg"];

/// The file that makes a folder a class.
pub(crate) const CLASS_FILE: &str = "class.json";

fn extension(name: &str) -> Option<&str> {
    name.rsplit_once('.').map(|(_, extension)| extension)
}

/// One name for every spelling that some file system takes for the same file.
fn fold(path: &str) -> String {
    path.nfc().collect::<String>().to_uppercase().to_lowercase()
}

/// Every path of a package together: each is a plain relative path, and no two
/// are one file (or folder) on Windows or macOS.
pub(crate) fn check_paths<'a>(paths: impl IntoIterator<Item = &'a str>) -> Result<()> {
    let mut seen: BTreeMap<String, &str> = BTreeMap::new();
    for path in paths {
        if let Err(why) = check_path(path) {
            return refused(format!("the file `{path}` is refused: {why}"));
        }
        if path.chars().any(is_invisible) {
            return refused(format!(
                "the file `{}` is refused: a character that is not seen",
                path.escape_default()
            ));
        }
        for part in path.split('/') {
            let stem = part.split('.').next().unwrap_or(part).trim_end();
            let upper = stem.to_uppercase();
            // The reserved names `check_path` does not list.
            let device = matches!(upper.as_str(), "CONIN$" | "CONOUT$" | "CLOCK$")
                || ["COM", "LPT"].iter().any(|port| {
                    upper
                        .strip_prefix(port)
                        .is_some_and(|n| matches!(n, "¹" | "²" | "³"))
                });
            if device {
                return refused(format!("the file `{path}` is refused: a device name"));
            }
            if part.eq_ignore_ascii_case(".git") {
                return refused(format!("the file `{path}` is refused: inside `.git`"));
            }
        }
        let ends = path.match_indices('/').map(|(i, _)| i).chain([path.len()]);
        for end in ends {
            let prefix = &path[..end];
            match seen.insert(fold(prefix), prefix) {
                Some(other) if other != prefix => {
                    return refused(format!(
                        "`{other}` and `{prefix}` differ only in case, which is one file on Windows and macOS"
                    ));
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn has_code(path: &str, why: &str) -> Result<()> {
    refused(format!(
        "`{path}` {why}. This version of Pulsar adds content packages only: it does not build or run code from a package"
    ))
}

/// Whether the file at `path` may be in a content package, by its name.
pub(crate) fn check_name(path: &str, languages: &LanguageRegistry) -> Result<()> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if BUILD_FILES.contains(&lower.as_str()) {
        return has_code(path, "is a file of code to build");
    }
    if extension(&lower).is_some_and(|e| CODE_EXTENSIONS.contains(&e)) {
        return has_code(path, "is code");
    }
    if SYSTEM_FILES.contains(&lower.as_str())
        || extension(&lower).is_some_and(|e| SYSTEM_EXTENSIONS.contains(&e))
    {
        return refused(format!(
            "`{path}` is a file the operating system acts on, which a package may not hold"
        ));
    }
    if languages
        .class_markers()
        .any(|marker| marker.eq_ignore_ascii_case(name))
        || languages.all().iter().any(|language| {
            extension(&lower).is_some_and(|e| language.file_extensions.contains(&e))
        })
    {
        return has_code(path, "is a script");
    }
    Ok(())
}

/// Source a plugin is built from. Every other kind in [`CODE_EXTENSIONS`] is
/// either built already or a script.
const SOURCE_EXTENSIONS: &[&str] = &[
    "rs", "c", "cc", "cpp", "cxx", "h", "hpp", "wgsl", "hlsl", "glsl", "metal",
];

/// Compiler output that [`CODE_EXTENSIONS`] does not name. (`obj` is left out:
/// it is also a mesh.)
const BUILT_EXTENSIONS: &[&str] = &["rlib", "rmeta", "pdb"];

/// Whether the file at `path` may be in a plugin's source, by its name. A
/// permission is given for source a person can read: nothing built already,
/// and nothing that changes how Cargo or the toolchain runs.
pub(crate) fn check_code_name(path: &str) -> Result<()> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let lower = name.to_ascii_lowercase();
    if SYSTEM_FILES.contains(&lower.as_str())
        || extension(&lower).is_some_and(|e| SYSTEM_EXTENSIONS.contains(&e))
    {
        return refused(format!(
            "`{path}` is a file the operating system acts on, which a package may not hold"
        ));
    }
    if matches!(lower.as_str(), "rust-toolchain" | "rust-toolchain.toml") {
        return refused(format!(
            "`{path}` chooses the compiler, which a package may not"
        ));
    }
    if extension(&lower).is_some_and(|e| {
        BUILT_EXTENSIONS.contains(&e)
            || (CODE_EXTENSIONS.contains(&e) && !SOURCE_EXTENSIONS.contains(&e))
    }) {
        return refused(format!(
            "`{path}` is a built program or a script: a plugin in a package is source only"
        ));
    }
    Ok(())
}

/// [`check_start`] for a plugin's file: a Rust file may start with an inner
/// attribute, which looks like a script's first line.
pub(crate) fn check_code_start(path: &str, bytes: &[u8]) -> Result<()> {
    let attribute = path.ends_with(".rs")
        && bytes
            .strip_prefix(b"#!")
            .is_some_and(|rest| rest.trim_ascii_start().starts_with(b"["));
    if attribute {
        return Ok(());
    }
    // A static library, whatever it is called.
    if bytes.starts_with(b"!<arch>\n") {
        return has_code(path, "is a built library");
    }
    check_start(path, bytes)
}

/// Whether what a file starts with is a program, whatever it is called.
pub(crate) fn check_start(path: &str, bytes: &[u8]) -> Result<()> {
    const PROGRAMS: &[&[u8]] = &[
        b"\x7fELF",
        b"\0asm",
        b"#!",
        &[0xfe, 0xed, 0xfa, 0xce],
        &[0xfe, 0xed, 0xfa, 0xcf],
        &[0xce, 0xfa, 0xed, 0xfe],
        &[0xcf, 0xfa, 0xed, 0xfe],
        &[0xca, 0xfe, 0xba, 0xbe],
    ];
    // "MZ" alone is two letters a text may start with; a program also holds
    // zero bytes in its header.
    let windows = bytes.starts_with(b"MZ") && bytes.len() >= 64 && bytes[..64].contains(&0);
    if windows || PROGRAMS.iter().any(|start| bytes.starts_with(start)) {
        return has_code(path, "is a program");
    }
    if bytes.len() < 1024 && bytes.starts_with(b"version https://git-lfs.github.com/spec/") {
        return refused(format!("`{path}` is a Git LFS pointer that cannot be read"));
    }
    Ok(())
}

/// A class in a package holds data only, and has its id already: a package is
/// never written to, so none can be given to it later.
pub(crate) fn check_class_folders<'a>(paths: impl Iterator<Item = &'a str> + Clone) -> Result<()> {
    let mut classes: BTreeMap<&str, bool> = BTreeMap::new();
    for path in paths.clone() {
        for (end, _) in path.match_indices('/') {
            if path[..end].to_ascii_lowercase().ends_with(".class") {
                classes.entry(&path[..end]).or_insert(false);
            }
        }
        if let Some(folder) = path
            .rsplit_once('/')
            .filter(|(_, name)| name.eq_ignore_ascii_case(CLASS_FILE))
            .map(|(folder, _)| folder)
        {
            classes.insert(folder, true);
        }
    }
    // Each path against its own folders, not against every class: a package
    // may hold tens of thousands of both.
    for path in paths {
        for (end, _) in path.match_indices('/') {
            if !classes.contains_key(&path[..end]) {
                continue;
            }
            let inside = &path[end + 1..];
            let data = CLASS_DATA
                .iter()
                .any(|name| inside.eq_ignore_ascii_case(name));
            let picture = extension(inside)
                .is_some_and(|e| CLASS_PICTURES.contains(&e.to_ascii_lowercase().as_str()));
            if inside.contains('/') || !(data || picture) {
                return has_code(
                    path,
                    "is in a class folder and is not the class's data, so it may be a script",
                );
            }
        }
    }
    if let Some((folder, _)) = classes.iter().find(|(_, identified)| !**identified) {
        return refused(format!("the class `{folder}` has no {CLASS_FILE}"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_that_leave_or_collide_are_refused() {
        for path in [
            "../x",
            "a/../../x",
            "/x",
            "C:/x",
            "c:x",
            "a\\..\\x",
            "a/CON",
            "aux.png",
            "a./b",
            "f:stream",
            ".git/hooks/post-checkout",
            "a/.GIT/config",
            "COM¹.txt",
        ] {
            assert!(check_paths([path]).is_err(), "{path:?}");
        }
        assert!(check_paths(["a/Rock.png", "a/rock.png"]).is_err());
        assert!(check_paths(["A/one", "a/two"]).is_err());
        assert!(check_paths(["caf\u{e9}", "cafe\u{301}"]).is_err());
        assert!(check_paths(["a/one", "a/two", "b/a/One"]).is_ok());
        assert!(check_paths([".g\u{200c}it/config"]).is_err());
        assert!(check_paths(["a/gnp.\u{202e}txt"]).is_err());
    }

    #[test]
    fn code_is_refused_by_name_and_by_content() {
        let none = LanguageRegistry::from_languages(Vec::new());
        for path in [
            "a/Cargo.toml",
            "build.rs",
            "p/pulsar-plugin.toml",
            "x.DLL",
            "s/run.sh",
            "a/logic.ts",
            "a/Desktop.ini",
            "autorun.inf",
            "a/readme.LNK",
            "a/site.url",
            "a/Open me.website",
            "a/files.search-ms",
            "a/more.SettingContent-ms",
            "a/dark.themepack",
            "a/help.chm",
            "a/photo.pif",
            "a/start.wsh",
        ] {
            assert!(check_name(path, &none).is_err(), "{path}");
        }
        assert!(check_name("content/rock.png", &none).is_ok());
        assert!(check_start("x.png", b"\x7fELF\x02").is_err());
        assert!(check_start("x.png", b"#!/bin/sh\n").is_err());
        assert!(check_start("x.txt", b"MZ are two letters").is_ok());
    }

    #[test]
    fn a_class_holds_only_data_and_has_an_id() {
        let ok = ["c/Rock.class/class.json", "c/Rock.class/prefab.json"];
        assert!(check_class_folders(ok.into_iter()).is_ok());
        for extra in ["c/Rock.class/logic.json", "c/Rock.class/sub/x.png"] {
            let paths = ["c/Rock.class/class.json", extra];
            assert!(check_class_folders(paths.into_iter()).is_err(), "{extra}");
        }
        assert!(check_class_folders(["c/Rock.class/prefab.json"].into_iter()).is_err());
    }
}
