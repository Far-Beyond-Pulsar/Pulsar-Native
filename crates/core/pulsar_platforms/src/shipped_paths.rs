//! Keeping the folders of the machine that builds a Shipping game out of the
//! program that players get.
//!
//! A path below the maker's home folder names them. The compiler writes such
//! paths into a program (panic locations, `file!()`), so a Shipping build has it
//! write other text in their place ([`keep_paths_out`]), and the program is then
//! read for any that are left ([`maker_paths_in`]).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::virtual_fs;

use crate::{TargetPlatform, tool};

/// Set while a Shipping game compiles. A crate that would name a folder of its
/// own sources (`env!("CARGO_MANIFEST_DIR")`, which the compiler's remapping
/// does not reach) names none then: see `helio_core::source_dir!`.
pub const NO_SOURCE_PATHS: &str = "PULSAR_NO_SOURCE_PATHS";

/// Shorter folders (`/`, `C:\`) name nobody, and are part of everything.
const SHORTEST: usize = 4;

const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

/// The folder of the toolchain that builds the project, which the compiler
/// knows: it need not be below the home folder.
fn toolchain_folder(project_root: &Path) -> Option<PathBuf> {
    let rustc = std::env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let args = ["--print", "sysroot"];
    let said = smol::block_on(tool::run_in(project_root, rustc, &args, QUERY_TIMEOUT)).ok()?;
    let folder = said.stdout.trim();
    (said.success && !folder.is_empty()).then(|| folder.into())
}

/// The folders that say where the game was built, each with what the program
/// says instead. The compiler uses the last that matches, so a folder inside
/// another comes after it.
fn maker_folders(
    project_root: &Path,
    toolchain: Option<PathBuf>,
    set: &impl Fn(&str) -> Option<OsString>,
) -> Vec<(String, &'static str)> {
    let folder = |name: &str| set(name).map(PathBuf::from);
    let home = folder(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let of_home = |name: &str| home.as_ref().map(|home| home.join(name));
    let found = [
        (home.clone(), "~"),
        (folder("CARGO_HOME").or_else(|| of_home(".cargo")), "cargo"),
        (toolchain, "toolchain"),
        (Some(project_root.to_path_buf()), "game"),
    ];
    let mut folders: Vec<(String, &'static str)> = found
        .into_iter()
        .filter_map(|(path, instead)| {
            let text = path?.to_string_lossy().into_owned();
            // Cargo gives the compiler paths without Windows' verbatim prefix.
            let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
            let text = text.trim_end_matches(['/', '\\']);
            (text.len() >= SHORTEST).then(|| (text.to_owned(), instead))
        })
        .collect();
    folders.sort_by_key(|(path, _)| path.len());
    folders
}

/// Have a Cargo command that builds a Shipping game of the project at
/// `project_root` for `platform` leave the maker's folders out of it: add to the
/// environment `envs` it is given, and return the arguments it takes besides.
pub fn keep_paths_out(
    platform: TargetPlatform,
    project_root: &Path,
    envs: &mut Vec<(String, String)>,
) -> Vec<String> {
    let toolchain = toolchain_folder(project_root);
    keep_paths_out_over(platform, project_root, toolchain, envs, |name| {
        std::env::var_os(name)
    })
}

/// [`keep_paths_out`] over the environment `set` gives.
fn keep_paths_out_over(
    platform: TargetPlatform,
    project_root: &Path,
    toolchain: Option<PathBuf>,
    envs: &mut Vec<(String, String)>,
    set: impl Fn(&str) -> Option<OsString>,
) -> Vec<String> {
    /// What separates the flags in `CARGO_ENCODED_RUSTFLAGS`.
    const SEPARATOR: &str = "\x1f";
    const ENCODED: &str = "CARGO_ENCODED_RUSTFLAGS";
    envs.push((NO_SOURCE_PATHS.to_owned(), "1".to_owned()));
    let Some(triple) = platform.triple() else {
        return Vec::new();
    };
    let mut flags: Vec<String> = maker_folders(project_root, toolchain, &set)
        .into_iter()
        .map(|(folder, instead)| format!("--remap-path-prefix={folder}={instead}"))
        .collect();
    if triple.ends_with("-msvc") {
        // The program names its `.pdb` file: by name, not by where it is.
        flags.push("-Clink-arg=/PDBALTPATH:%_PDB%".to_owned());
    }
    let given = |name: &str| {
        envs.iter()
            .find(|(known, _)| known == name)
            .map(|(_, value)| value.clone())
            .or_else(|| set(name).map(|value| value.to_string_lossy().into_owned()))
    };
    // With either general variable set, Cargo reads no flags from anywhere else.
    let general = match (given(ENCODED), given("RUSTFLAGS")) {
        (Some(encoded), _) => Some((encoded, SEPARATOR)),
        (None, Some(plain)) => Some((plain, " ")),
        (None, None) => None,
    };
    match general {
        Some((theirs, separator)) => {
            let all: Vec<&str> = theirs
                .split(separator)
                .filter(|flag| !flag.is_empty())
                .chain(flags.iter().map(String::as_str))
                .collect();
            let all = all.join(SEPARATOR);
            envs.retain(|(name, _)| name != ENCODED);
            envs.push((ENCODED.to_owned(), all));
            Vec::new()
        }
        // Cargo adds these to the target's flags of the project and of the
        // platform. Unlike an environment variable, a list keeps a space in a
        // folder's name.
        None => vec![
            "--config".to_owned(),
            format!(
                "target.{triple}.rustflags={}",
                serde_json::Value::from(flags)
            ),
        ],
    }
}

/// What a folder's text may be written as in a program.
fn forms(folder: &str) -> Vec<String> {
    let mut forms = vec![
        folder.to_owned(),
        folder.replace('\\', "/"),
        folder.replace('\\', r"\\"),
    ];
    forms.dedup();
    forms
}

/// The first of `folders` that `bytes` hold a path below.
fn folder_in<'a>(bytes: &[u8], folders: &'a [String]) -> Option<&'a str> {
    let sought: Vec<(Vec<u8>, &str)> = folders
        .iter()
        .flat_map(|folder| {
            forms(folder)
                .into_iter()
                .map(move |form| (form.into_bytes(), folder.as_str()))
        })
        .collect();
    let mut first = [false; 256];
    for (form, _) in &sought {
        if let Some(&byte) = form.first() {
            first[usize::from(byte)] = true;
        }
    }
    bytes
        .iter()
        .enumerate()
        .filter(|&(_, &byte)| first[usize::from(byte)])
        .find_map(|(at, _)| {
            let rest = &bytes[at..];
            // A separator follows: `/home/ann` is not in `/home/annex`.
            sought.iter().find_map(|(form, folder)| {
                (rest.starts_with(form) && matches!(rest.get(form.len()), Some(b'/' | b'\\')))
                    .then_some(*folder)
            })
        })
}

/// What of the built game in `folder` names a folder of the machine that built
/// it, one line for each file. Its content is not read.
pub fn maker_paths_in(folder: &Path, project_root: &Path) -> Vec<String> {
    let toolchain = toolchain_folder(project_root);
    let set = |name: &str| std::env::var_os(name);
    let folders: Vec<String> = maker_folders(project_root, toolchain, &set)
        .into_iter()
        .map(|(folder, _)| folder)
        .collect();
    named_in(folder, &folders)
}

fn named_in(folder: &Path, folders: &[String]) -> Vec<String> {
    let mut found = Vec::new();
    let mut waiting = vec![folder.to_path_buf()];
    while let Some(dir) = waiting.pop() {
        let entries = match virtual_fs::list_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => {
                found.push(format!("{} could not be read: {error}", dir.display()));
                continue;
            }
        };
        for entry in entries {
            let path = dir.join(&entry.name);
            if entry.is_dir {
                // Packaging reads the content by itself.
                if entry.name != pulsar_content::CONTENT_DIR_NAME {
                    waiting.push(path);
                }
                continue;
            }
            match virtual_fs::read_file(&path) {
                Ok(bytes) => {
                    if let Some(named) = folder_in(&bytes, folders) {
                        found.push(format!(
                            "{} holds a path below {named} of this machine",
                            path.display()
                        ));
                    }
                }
                Err(error) => found.push(format!("{} could not be read: {error}", path.display())),
            }
        }
    }
    found.sort();
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINUX: TargetPlatform = TargetPlatform::LinuxX86_64Gnu;
    const HOME: &str = if cfg!(windows) { "USERPROFILE" } else { "HOME" };

    fn environment(name: &str) -> Option<OsString> {
        (name == HOME).then(|| "/home/ann smith".into())
    }

    #[test]
    fn the_compiler_is_told_to_leave_the_makers_folders_out() {
        let mut envs = Vec::new();
        let args = keep_paths_out_over(
            LINUX,
            Path::new("/work/star"),
            Some("/opt/tools/stable".into()),
            &mut envs,
            environment,
        );
        assert_eq!(envs, [(NO_SOURCE_PATHS.to_owned(), "1".to_owned())]);
        assert_eq!(args[0], "--config");
        let list = args[1]
            .strip_prefix("target.x86_64-unknown-linux-gnu.rustflags=")
            .expect("the target's flags");
        let flags: Vec<String> = serde_json::from_str(list).expect("a list");
        assert!(
            flags.contains(&"--remap-path-prefix=/home/ann smith=~".to_owned()),
            "{flags:?}"
        );
        assert!(flags.contains(&"--remap-path-prefix=/work/star=game".to_owned()));
        assert!(flags.contains(&"--remap-path-prefix=/opt/tools/stable=toolchain".to_owned()));
        // The home folder first: the compiler takes the last that matches.
        assert!(flags.last().is_some_and(|flag| flag.ends_with("=cargo")));
    }

    #[test]
    fn flags_already_in_the_environment_are_kept() {
        let mut envs = vec![("CARGO_ENCODED_RUSTFLAGS".to_owned(), "-Ca=b".to_owned())];
        let args = keep_paths_out_over(
            LINUX,
            Path::new("/work/star"),
            Some("/opt/tools/stable".into()),
            &mut envs,
            environment,
        );
        assert!(args.is_empty(), "{args:?}");
        let (_, flags) = envs
            .iter()
            .find(|(name, _)| name == "CARGO_ENCODED_RUSTFLAGS")
            .expect("the flags");
        assert!(
            flags.starts_with("-Ca=b\u{1f}--remap-path-prefix="),
            "{flags}"
        );
    }

    #[test]
    fn a_built_file_with_the_makers_folder_is_found() {
        let built = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = built.path().join(path);
            virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
            virtual_fs::write_file(&path, text.as_bytes()).unwrap();
        };
        write("game", "..panicked at /home/ann/.cargo/x.rs..");
        write("libs/clean", "/home/annex/x.rs ~/x.rs");
        write("Content/a.pak", "/home/ann/x");
        let found = named_in(built.path(), &["/home/ann".to_owned()]);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(
            found[0].contains("game holds a path below /home/ann"),
            "{found:?}"
        );
    }
}
