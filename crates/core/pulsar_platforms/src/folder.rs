//! Gathering a finished desktop build into a folder that runs by itself: the
//! program, the shared libraries it loads and the packed content.
//!
//! A platform whose games are programs says how its files are named
//! ([`Naming`]) and builds its package from [`assemble`].

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

use engine_fs::virtual_fs;
use pulsar_content::CONTENT_DIR_NAME;

use crate::entry::IMPLEMENTATION_LIBRARIES;
use crate::{PackageRequest, notices, tool};

const QUERY_TIMEOUT: Duration = Duration::from_secs(60);

/// How a platform names the files of a build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Naming {
    pub program_suffix: &'static str,
    pub library_prefix: &'static str,
    pub library_suffix: &'static str,
    /// Whether the system finds a library whatever the case of its name.
    pub any_case: bool,
}

impl Naming {
    /// How the machine this runs on names them.
    pub const HOST: Self = Self {
        program_suffix: std::env::consts::EXE_SUFFIX,
        library_prefix: std::env::consts::DLL_PREFIX,
        library_suffix: std::env::consts::DLL_SUFFIX,
        any_case: cfg!(windows),
    };

    fn key(&self, name: &str) -> String {
        if self.any_case {
            name.to_ascii_lowercase()
        } else {
            name.to_owned()
        }
    }
}

/// A build's program and the shared libraries it loads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Program {
    pub program: PathBuf,
    pub libraries: Vec<PathBuf>,
}

/// The program of `request`'s build and what it loads: the implementation
/// libraries, and every library of the build or of the Rust toolchain that it
/// or one of those names.
pub async fn program(request: &PackageRequest, naming: Naming) -> Result<Program, String> {
    program_with(request, naming, &[]).await
}

/// [`program`], also taking what the program loads from `also`: libraries a
/// platform carries that no build makes.
pub async fn program_with(
    request: &PackageRequest,
    naming: Naming,
    also: &[PathBuf],
) -> Result<Program, String> {
    let name = request
        .game
        .binaries
        .first()
        .ok_or("the build made no program")?;
    let program = request
        .build_dir
        .join(format!("{name}{}", naming.program_suffix));
    if !virtual_fs::is_file(&program) {
        return Err(format!("The build left no {}", program.display()));
    }
    let mut args = vec!["--print", "target-libdir"];
    if let Some(triple) = request.platform.triple() {
        args.extend(["--target", triple]);
    }
    let rust = tool::run_in(&request.project_root, "rustc", &args, QUERY_TIMEOUT)
        .await
        .map_err(|error| format!("rustc: {error:?}"))?;
    if !rust.success {
        return Err(format!("rustc: {}", rust.stderr.trim()));
    }
    let mut folders = vec![
        request.build_dir.clone(),
        request.build_dir.join("deps"),
        PathBuf::from(rust.stdout.trim()),
    ];
    folders.extend_from_slice(also);
    let libraries = loaded(&program, &folders, naming)?;
    Ok(Program { program, libraries })
}

/// The libraries `program` loads from `folders`, the first folder holding a name
/// winning.
fn loaded(program: &Path, folders: &[PathBuf], naming: Naming) -> Result<Vec<PathBuf>, String> {
    let mut known: BTreeMap<String, PathBuf> = BTreeMap::new();
    for folder in folders {
        let Ok(entries) = virtual_fs::list_dir(folder) else {
            continue;
        };
        for entry in entries {
            if !entry.is_dir && entry.name.ends_with(naming.library_suffix) {
                known
                    .entry(naming.key(&entry.name))
                    .or_insert_with(|| folder.join(&entry.name));
            }
        }
    }
    let mut waiting = vec![program.to_path_buf()];
    for name in IMPLEMENTATION_LIBRARIES {
        let file = format!("{}{name}{}", naming.library_prefix, naming.library_suffix);
        let found = known
            .get(&naming.key(&file))
            .ok_or_else(|| format!("The build left no {file}, which the game loads"))?;
        waiting.push(found.clone());
    }
    let mut found: BTreeSet<PathBuf> = waiting.iter().skip(1).cloned().collect();
    while let Some(file) = waiting.pop() {
        let bytes =
            virtual_fs::read_file(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        for name in named(&bytes, naming.library_suffix) {
            if let Some(library) = known.get(&naming.key(name))
                && found.insert(library.clone())
            {
                waiting.push(library.clone());
            }
        }
    }
    Ok(found.into_iter().collect())
}

/// The file names ending in `suffix` written in `bytes`: a program's import
/// table holds the name of every library it loads, in every executable format.
fn named<'a>(bytes: &'a [u8], suffix: &str) -> BTreeSet<&'a str> {
    let suffix = suffix.as_bytes();
    let in_name = |byte: u8| byte.is_ascii_alphanumeric() || b"_-.+".contains(&byte);
    let mut names = BTreeSet::new();
    for (start, window) in bytes.windows(suffix.len()).enumerate() {
        if !window.eq_ignore_ascii_case(suffix) {
            continue;
        }
        let end = start + suffix.len();
        let begin = bytes[..start]
            .iter()
            .rposition(|&byte| !in_name(byte))
            .map_or(0, |at| at + 1);
        if let Ok(name) = std::str::from_utf8(&bytes[begin..end]) {
            names.insert(name);
        }
    }
    names
}

/// Package `request`'s build as a folder named after the game, holding the
/// program, its libraries and its content side by side. Gives the program in it.
pub async fn package(request: PackageRequest, naming: Naming) -> Result<PathBuf, String> {
    let found = program(&request, naming).await?;
    let folder = request.output_dir.join(&request.game.name);
    fresh(&folder)?;
    let name = format!("{}{}", request.game.name, naming.program_suffix);
    let made = assemble(&request, &found, &name, &folder, &folder)?;
    // A folder made where files have no executable bit does not start on Linux
    // until someone sets it. The archive has it.
    if let Some(step) = run_step(naming, &name, cfg!(unix)) {
        let runs: BTreeSet<&str> = found
            .libraries
            .iter()
            .filter_map(|library| library.file_name()?.to_str())
            .chain([name.as_str()])
            .collect();
        let packed = request
            .output_dir
            .join(format!("{}.tar.gz", request.game.name));
        archive(&folder, &packed, &runs)?;
        tracing::warn!(
            target: "package",
            "Copy {} to Linux and unpack it there, or: {step}",
            packed.display()
        );
    }
    Ok(made)
}

/// What the player of a Linux folder has to do when the machine that made it
/// could not mark `program` as executable.
fn run_step(naming: Naming, program: &str, host_has_modes: bool) -> Option<String> {
    (naming.library_suffix == ".so" && !host_has_modes).then(|| {
        format!(
            "This computer cannot mark files as executable. On Linux, in the game's folder, \
             run once: chmod +x \"{program}\""
        )
    })
}

/// Write `folder`, under its own name, as a gzipped tar at `to`. The files of
/// its top named in `runs` may be executed; every other file is only read.
fn archive(folder: &Path, to: &Path, runs: &BTreeSet<&str>) -> Result<(), String> {
    let at = |error: &dyn std::fmt::Display| format!("{}: {error}", to.display());
    let name = folder.file_name().ok_or("a folder without a name")?;
    let file = virtual_fs::open_write(to).map_err(|error| at(&error))?;
    let gzip = flate2::write::GzEncoder::new(file, flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    append(&mut tar, folder, Path::new(name), Some(runs)).map_err(|error| at(&error))?;
    let file = tar
        .into_inner()
        .and_then(flate2::write::GzEncoder::finish)
        .map_err(|error| at(&error))?;
    file.finish().map_err(|error| at(&error))
}

/// `folder`'s files at `place` in `tar`, a file at a time: content is gigabytes.
fn append(
    tar: &mut tar::Builder<impl std::io::Write>,
    folder: &Path,
    place: &Path,
    runs: Option<&BTreeSet<&str>>,
) -> Result<(), String> {
    let mut entries =
        virtual_fs::list_dir(folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in entries {
        let (from, to) = (folder.join(&entry.name), place.join(&entry.name));
        if entry.is_dir {
            append(tar, &from, &to, None)?;
            continue;
        }
        let failed = |error: &dyn std::fmt::Display| format!("{}: {error}", from.display());
        let mut header = tar::Header::new_gnu();
        header.set_size(virtual_fs::metadata(&from).map_err(|e| failed(&e))?.size);
        let executable = runs.is_some_and(|runs| runs.contains(entry.name.as_str()));
        header.set_mode(if executable { 0o755 } else { 0o644 });
        let read = virtual_fs::open_read(&from).map_err(|e| failed(&e))?;
        tar.append_data(&mut header, &to, read)
            .map_err(|e| failed(&e))?;
    }
    Ok(())
}

/// Put `program` (as `name`), its libraries and what goes beside them in
/// `programs`, and `request`'s content, when it packed any, in `content_parent`. Gives the program's place.
pub fn assemble(
    request: &PackageRequest,
    program: &Program,
    name: &str,
    programs: &Path,
    content_parent: &Path,
) -> Result<PathBuf, String> {
    let made = programs.join(name);
    place(&program.program, &made, false)?;
    for library in &program.libraries {
        let file = library.file_name().ok_or("a library without a name")?;
        place(library, &programs.join(file), false)?;
    }
    for (file, path) in &request.game.beside {
        place(file, &programs.join(path), false)?;
    }
    if let Some(content) = &request.content_dir {
        tree(content, &content_parent.join(CONTENT_DIR_NAME))?;
    }
    let placed: Vec<PathBuf> = program
        .libraries
        .iter()
        .cloned()
        .chain(request.game.beside.iter().map(|(file, _)| file.clone()))
        .collect();
    // A package without its notices still runs: say so rather than fail the build.
    if let Err(error) = notices::write(request, &placed, content_parent) {
        tracing::warn!("The licence notices were not written: {error}");
    }
    Ok(made)
}

/// An empty `folder`: what an earlier package left goes.
pub fn fresh(folder: &Path) -> Result<(), String> {
    if virtual_fs::is_dir(folder) {
        virtual_fs::delete_path(folder).map_err(|error| {
            format!(
                "{} could not be replaced (is the game still running?): {error}",
                folder.display()
            )
        })?;
    }
    virtual_fs::create_dir_all(folder).map_err(|error| format!("{}: {error}", folder.display()))
}

/// `from` at `to`: a copy, or with `share` the same bytes where the disk can.
fn place(from: &Path, to: &Path, share: bool) -> Result<(), String> {
    let placed = if share {
        virtual_fs::link(from, to)
    } else {
        virtual_fs::copy(from, to)
    };
    placed.map_err(|error| format!("{} to {}: {error}", from.display(), to.display()))
}

/// Everything under `from` at `to`, sharing the bytes: content is gigabytes, and
/// a build never changes a packed file in place.
fn tree(from: &Path, to: &Path) -> Result<(), String> {
    virtual_fs::create_dir_all(to).map_err(|error| format!("{}: {error}", to.display()))?;
    let entries =
        virtual_fs::list_dir(from).map_err(|error| format!("{}: {error}", from.display()))?;
    for entry in entries {
        let (source, target) = (from.join(&entry.name), to.join(&entry.name));
        if entry.is_dir {
            tree(&source, &target)?;
        } else {
            place(&source, &target, true)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMING: Naming = Naming {
        program_suffix: "",
        library_prefix: "lib",
        library_suffix: ".so",
        any_case: false,
    };

    fn write(path: &Path, text: &str) {
        virtual_fs::write_file(path, text.as_bytes()).unwrap();
    }

    #[test]
    fn an_archive_says_which_files_run() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("Game");
        virtual_fs::create_dir_all(&folder.join("Content")).unwrap();
        write(&folder.join("Game"), "program");
        write(&folder.join("libstd.so"), "library");
        write(&folder.join("notices.txt"), "notices");
        write(&folder.join("Content").join("Game"), "content");
        let packed = temp.path().join("Game.tar.gz");
        archive(&folder, &packed, &BTreeSet::from(["Game", "libstd.so"])).unwrap();

        let file = virtual_fs::open_read(&packed).unwrap();
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(file));
        let found: BTreeMap<String, (u32, String)> = tar
            .entries()
            .unwrap()
            .map(|entry| {
                let mut entry = entry.unwrap();
                let path = entry.path().unwrap().to_string_lossy().into_owned();
                let mode = entry.header().mode().unwrap();
                let mut text = String::new();
                std::io::Read::read_to_string(&mut entry, &mut text).unwrap();
                (path, (mode, text))
            })
            .collect();
        let file = |mode: u32, text: &str| (mode, text.to_owned());
        assert_eq!(
            found,
            BTreeMap::from([
                ("Game/Content/Game".to_owned(), file(0o644, "content")),
                ("Game/Game".to_owned(), file(0o755, "program")),
                ("Game/libstd.so".to_owned(), file(0o755, "library")),
                ("Game/notices.txt".to_owned(), file(0o644, "notices")),
            ])
        );
    }

    #[test]
    fn what_a_program_names_is_followed_with_the_implementations() {
        let folder = tempfile::tempdir().unwrap();
        let build = folder.path().to_path_buf();
        write(&build.join("game"), "\0libapi.so\0libc.so\0");
        write(&build.join("libapi.so"), "\0@rpath/libstd.so\0");
        for name in [
            "libstd.so",
            "libunused.so",
            "libscenedb_impl.so",
            "libprofiling_impl.so",
        ] {
            write(&build.join(name), "");
        }
        let found = loaded(&build.join("game"), std::slice::from_ref(&build), NAMING).unwrap();
        let names: Vec<_> = found
            .iter()
            .filter_map(|path| path.file_name()?.to_str())
            .collect();
        assert_eq!(
            names,
            [
                "libapi.so",
                "libprofiling_impl.so",
                "libscenedb_impl.so",
                "libstd.so"
            ]
        );
    }

    #[test]
    fn what_goes_beside_a_game_is_placed_at_its_path() {
        let folder = tempfile::tempdir().unwrap();
        let (build, out) = (folder.path().join("build"), folder.path().join("out"));
        for name in ["game", "vendor.so", "terms.txt"] {
            write(&build.join(name), name);
        }
        let request = PackageRequest {
            platform: crate::TargetPlatform::LinuxX86_64Gnu,
            project_root: folder.path().into(),
            profile: engine_state::build_config::BuildProfile::Release,
            cargo_args: Vec::new(),
            manifest: None,
            build_dir: build.clone(),
            game: crate::GamePackage {
                beside: vec![
                    (build.join("vendor.so"), "vendor.so".into()),
                    (build.join("terms.txt"), "Licenses/vendor.txt".into()),
                ],
                ..Default::default()
            },
            content_dir: None,
            output_dir: out.clone(),
        };
        let program = Program {
            program: build.join("game"),
            libraries: Vec::new(),
        };
        fresh(&out).unwrap();
        assemble(&request, &program, "My Game", &out, &out).unwrap();
        for (path, text) in [
            ("My Game", "game"),
            ("vendor.so", "vendor.so"),
            ("Licenses/vendor.txt", "terms.txt"),
        ] {
            assert_eq!(virtual_fs::read_to_string(&out.join(path)).unwrap(), text);
        }
    }

    #[test]
    fn a_linux_folder_made_without_file_modes_says_what_to_run() {
        let step = run_step(NAMING, "My Game", false).unwrap();
        assert!(step.ends_with("chmod +x \"My Game\""), "{step}");
        assert_eq!(run_step(NAMING, "My Game", true), None);
        let windows = Naming {
            program_suffix: ".exe",
            library_prefix: "",
            library_suffix: ".dll",
            any_case: true,
        };
        assert_eq!(run_step(windows, "My Game.exe", false), None);
    }

    #[test]
    fn a_build_without_an_implementation_is_refused() {
        let folder = tempfile::tempdir().unwrap();
        write(&folder.path().join("game"), "");
        let error =
            loaded(&folder.path().join("game"), &[folder.path().into()], NAMING).unwrap_err();
        assert!(error.contains("libscenedb_impl.so"), "{error}");
    }
}
