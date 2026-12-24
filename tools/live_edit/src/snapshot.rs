//! What the running program was built from: its compiled crates, and how each of
//! them is compiled.
//!
//! A later build in the same target folder replaces the compiled crates, and a
//! patch has to be compiled against those the program has. So they are kept in a
//! folder of their own, as links, which cost no space until a build replaces them.
//!
//! Cargo tells nobody how it calls the compiler for a crate that is up to date.
//! The kept folder is a target folder too, so Cargo is run on it once with every
//! crate of this checkout marked as not compiled and [`record`] in the compiler's place,
//! which writes each call down and compiles nothing.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result, bail};
use serde::{Deserialize, Serialize};

use crate::{cargo, disk, library};

/// Tells this program that it stands in the compiler's place, and where to write.
const RECORD_INTO: &str = "LIVE_EDIT_RECORD_INTO";

/// One call of the compiler.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Call {
    pub compiler: String,
    pub arguments: Vec<String>,
    pub folder: PathBuf,
    pub variables: BTreeMap<String, String>,
}

impl Call {
    /// The value after `name`.
    pub fn value(&self, name: &str) -> Option<&str> {
        let at = self.arguments.iter().position(|word| word == name)?;
        self.arguments.get(at + 1).map(String::as_str)
    }

    /// The value of `-C name=..`.
    pub fn codegen(&self, name: &str) -> Option<&str> {
        let values = self
            .arguments
            .iter()
            .filter_map(|word| word.split_once('='));
        values
            .filter(|(key, _)| *key == name)
            .map(|(_, value)| value)
            .next_back()
    }

    /// The library this call makes, if it makes one a program is linked from.
    pub fn library(&self) -> Option<PathBuf> {
        let kinds: Vec<&str> = self
            .arguments
            .windows(2)
            .filter(|pair| pair[0] == "--crate-type")
            .map(|pair| pair[1].as_str())
            .collect();
        if !kinds.iter().any(|kind| matches!(*kind, "lib" | "rlib")) {
            return None;
        }
        let name = self.value("--crate-name")?;
        let extra = self.codegen("extra-filename").unwrap_or_default();
        let folder = Path::new(self.value("--out-dir")?);
        Some(folder.join(format!("lib{name}{extra}.rlib")))
    }
}

/// The compiled crates a program was built from.
#[derive(Debug)]
pub struct Snapshot {
    /// The calls that made libraries, by the name of the package.
    calls: BTreeMap<String, Vec<Call>>,
    /// The folder with every compiled crate, and the one with Rust's own.
    folders: [PathBuf; 2],
}

impl Snapshot {
    /// Run `cargo build` with `arguments` in `repository`. `None` when the build
    /// failed: Cargo has said why.
    pub fn build(repository: &Path, arguments: &[String]) -> Result<Option<Built>> {
        Built::new(repository, arguments)
    }

    /// The compiled crate that has `name` for others to use.
    pub fn supplier(&self, name: &str) -> Result<Option<PathBuf>> {
        for folder in &self.folders {
            for file in names(folder)?.iter().filter(|file| file.ends_with(".rlib")) {
                let path = folder.join(file);
                // SAFETY: nobody writes the kept build or Rust's own crates.
                let bytes = unsafe { disk::map(&path) }?;
                if library::has(&bytes, name) {
                    return Ok(Some(path));
                }
            }
        }
        Ok(None)
    }

    /// How the library of `package` is compiled: more than once when the program
    /// has it with different features.
    pub fn calls(&self, package: &str) -> &[Call] {
        self.calls.get(package).map_or(&[], Vec::as_slice)
    }
}

impl Snapshot {
    /// The libraries compiled with the library of `call` at hand, by the name of
    /// their package: only they can refer to something of it by name.
    pub fn dependents(&self, call: &Call) -> Vec<(&str, PathBuf)> {
        let all: Vec<(&str, &Call, PathBuf)> = self
            .calls
            .iter()
            .flat_map(|(package, calls)| calls.iter().map(move |call| (package, call)))
            .filter_map(|(package, call)| Some((&**package, call, call.library()?)))
            .collect();
        let mut open: Vec<PathBuf> = call.library().into_iter().collect();
        let mut found = BTreeMap::new();
        while let Some(library) = open.pop() {
            let stem = library.with_extension("");
            for (package, call, path) in &all {
                let uses = call.arguments.windows(2).any(|pair| {
                    let path = pair[1].split_once('=').map_or("", |(_, path)| path);
                    pair[0] == "--extern" && Path::new(path).with_extension("") == stem
                });
                if uses && found.insert(path.clone(), *package).is_none() {
                    open.push(path.clone());
                }
            }
        }
        found
            .into_iter()
            .map(|(path, package)| (package, path))
            .collect()
    }
}

/// What one run of Cargo says it built, or found built.
#[derive(Debug)]
pub struct Built {
    /// `target/<profile>`.
    pub folder: PathBuf,
    /// The profile's folder name.
    profile: OsString,
    /// The names of the units: `<crate>-<hash>` and `<package>-<hash>`, without
    /// the hash where Cargo does not say it.
    units: HashSet<String>,
    hashes: HashSet<String>,
}

impl Built {
    fn new(repository: &Path, arguments: &[String]) -> Result<Option<Self>> {
        let output = cargo::outside("cargo")
            .arg("build")
            .args(arguments)
            .args(["--message-format", "json-render-diagnostics"])
            .current_dir(repository)
            .stdin(Stdio::null())
            .stderr(Stdio::inherit())
            .output()
            .context("cargo")?;
        if !output.status.success() {
            return Ok(None);
        }
        let mut files = BTreeSet::new();
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let named = message["filenames"].as_array().into_iter().flatten();
            files.extend(named.filter_map(|file| file.as_str().map(PathBuf::from)));
            files.extend(message["out_dir"].as_str().map(PathBuf::from));
        }
        let deps = files
            .iter()
            .filter_map(|file| file.parent())
            .find(|folder| folder.ends_with("deps"))
            .context("cargo named no compiled crate")?;
        let folder = deps.parent().unwrap_or(deps).to_owned();
        let profile = folder.file_name().unwrap_or_default().to_owned();
        let mut built = Self {
            folder,
            profile,
            units: HashSet::new(),
            hashes: HashSet::new(),
        };
        for file in &files {
            let Ok(inside) = file.strip_prefix(&built.folder) else {
                continue;
            };
            let parts: Vec<_> = inside.iter().map(|part| part.to_string_lossy()).collect();
            // `deps/<unit>.rlib`, `build/<unit>/..`, or the copy beside the program.
            let unit = match &*parts[0] {
                "deps" | "build" if parts.len() > 1 => unit_of(&parts[1]),
                _ => unit_of(&parts[0]),
            };
            match hash_of(&unit) {
                Some(hash) => built.hashes.insert(hash.to_owned()),
                None => built.units.insert(unit),
            };
        }
        Ok(Some(built))
    }

    /// Whether a file or folder of Cargo's is of this build.
    fn has(&self, name: &str) -> bool {
        let unit = unit_of(name);
        match hash_of(&unit) {
            Some(hash) => {
                let without = &unit[..unit.len() - hash.len() - 1];
                self.hashes.contains(hash)
                    || self.units.contains(without)
                    || self.units.contains(&without.replace('-', "_"))
            }
            // A shared library.
            None => self.units.contains(&unit),
        }
    }

    /// Keep what was built in `folder`, which is emptied. `arguments` are those of
    /// the build.
    pub fn keep(self, repository: &Path, arguments: &[String], folder: &Path) -> Result<Snapshot> {
        disk::remove(folder)?;
        let target = folder.join("target");
        let profile = target.join(&self.profile);
        self.copy(&profile)?;
        let calls = record_calls(repository, arguments, folder, &target)?;
        // Cargo removes a library before it has it compiled.
        self.keep_crates(&profile)?;
        let own = Command::new("rustc")
            .args(["--print", "target-libdir"])
            .current_dir(repository)
            .output()
            .context("rustc")?;
        let own = PathBuf::from(String::from_utf8(own.stdout)?.trim());
        let folders = [profile.join("deps"), own];
        Ok(Snapshot { calls, folders })
    }

    /// Bring what Cargo needs to find everything built to `to`.
    fn copy(&self, to: &Path) -> Result<()> {
        // Cargo writes into these again, so they cannot share their bytes.
        for part in [".fingerprint", "build"] {
            let from = self.folder.join(part);
            for entry in disk::list(&from)? {
                if self.has(&entry.name) {
                    disk::copy_folder(&from.join(&entry.name), &to.join(part).join(&entry.name))?;
                }
            }
        }
        self.keep_crates(to)
    }

    fn keep_crates(&self, to: &Path) -> Result<()> {
        let (from, to) = (self.folder.join("deps"), to.join("deps"));
        disk::create(&to)?;
        let have: HashSet<String> = names(&to)?.into_iter().collect();
        let kinds = ["rlib", "rmeta", "d", std::env::consts::DLL_EXTENSION, "lib"];
        for name in names(&from)? {
            let wanted = Path::new(&name)
                .extension()
                .is_some_and(|kind| kinds.iter().any(|wanted| kind == *wanted));
            if wanted && !have.contains(&name) && self.has(&name) {
                disk::link(&from.join(&name), &to.join(&name))?;
            }
        }
        Ok(())
    }
}

fn names(folder: &Path) -> Result<Vec<String>> {
    let entries = disk::list(folder)?;
    Ok(entries.into_iter().map(|entry| entry.name).collect())
}

/// `libhelio-1f..9e.rlib` is of the unit `helio-1f..9e`.
fn unit_of(name: &str) -> String {
    let stem = name.split('.').next().unwrap_or(name);
    let file = stem.len() < name.len();
    match stem.strip_prefix("lib") {
        Some(stem) if file => stem.to_owned(),
        _ => stem.to_owned(),
    }
}

/// The 16 digits at the end of a unit's name.
fn hash_of(unit: &str) -> Option<&str> {
    let (_, hash) = unit.rsplit_once('-')?;
    (hash.len() == 16 && hash.bytes().all(|digit| digit.is_ascii_hexdigit())).then_some(hash)
}

/// Have Cargo call the compiler for every crate of this checkout, with this program in
/// its place.
fn record_calls(
    repository: &Path,
    arguments: &[String],
    folder: &Path,
    target: &Path,
) -> Result<BTreeMap<String, Vec<Call>>> {
    let packages = packages(repository)?;
    let fingerprints = target.join(profile_folder(target)?).join(".fingerprint");
    for unit in names(&fingerprints)? {
        let package = hash_of(&unit).map(|hash| &unit[..unit.len() - hash.len() - 1]);
        let library = || -> Result<bool> {
            let files = names(&fingerprints.join(&unit))?;
            Ok(files.iter().any(|file| file.starts_with("lib-")))
        };
        if package.is_some_and(|package| packages.contains(package)) && library()? {
            disk::remove(&fingerprints.join(&unit))?;
        }
    }
    let into = folder.join("calls");
    disk::create(&into)?;
    let output = cargo::outside("cargo")
        .arg("build")
        .args(arguments)
        .args(["--message-format", "short", "--target-dir"])
        .arg(target)
        .env("RUSTC_WRAPPER", std::env::current_exe()?)
        .env(RECORD_INTO, &into)
        .current_dir(repository)
        .stdin(Stdio::null())
        .output()
        .context("cargo")?;
    if !output.status.success() {
        bail!(
            "asking cargo how it calls the compiler: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let mut calls: BTreeMap<String, Vec<Call>> = BTreeMap::new();
    for name in names(&into)? {
        let call: Call = serde_json::from_slice(&disk::read(&into.join(name))?)?;
        if let (Some(package), Some(_)) = (call.variables.get("CARGO_PKG_NAME"), call.library()) {
            calls.entry(package.clone()).or_default().push(call);
        }
    }
    Ok(calls)
}

/// The one profile of a kept target folder.
fn profile_folder(target: &Path) -> Result<String> {
    let entries = disk::list(target)?;
    entries
        .into_iter()
        .find(|entry| entry.is_dir)
        .map(|entry| entry.name)
        .context("nothing was kept")
}

/// The names of the packages built from this checkout.
fn packages(repository: &Path) -> Result<HashSet<String>> {
    Ok(crate::packages::Packages::read(repository)?
        .names()
        .map(str::to_owned)
        .collect())
}

/// When Cargo started this program in the compiler's place: write the call down
/// and say it went well, or make it when it is only a question. `None` when it is
/// not that.
pub fn record() -> Option<Result<std::process::ExitCode>> {
    let into = PathBuf::from(std::env::var_os(RECORD_INTO)?);
    Some(record_into(&into))
}

fn record_into(into: &Path) -> Result<std::process::ExitCode> {
    let mut words = std::env::args().skip(1);
    let compiler = words.next().context("cargo names the compiler")?;
    let mut arguments = Vec::new();
    for word in words {
        match word.strip_prefix('@') {
            // Cargo puts them in a file when they are too long for a command.
            Some(file) => {
                let text = disk::read_text(Path::new(file))?;
                arguments.extend(text.lines().map(str::to_owned));
            }
            None => arguments.push(word),
        }
    }
    let call = Call {
        compiler,
        arguments,
        folder: std::env::current_dir()?,
        variables: std::env::vars()
            .filter(|(name, _)| !matches!(name.as_str(), RECORD_INTO | "RUSTC_WRAPPER"))
            .collect(),
    };
    // `___` and the calls without a name ask what the compiler can do.
    let name = match call.value("--crate-name") {
        Some(name) if name != "___" => name,
        _ => {
            let status = Command::new(&call.compiler)
                .args(&call.arguments)
                .status()
                .with_context(|| call.compiler.clone())?;
            let code = status.code().and_then(|code| u8::try_from(code).ok());
            return Ok(code.unwrap_or(1).into());
        }
    };
    let file = into.join(format!("{name}-{}.json", std::process::id()));
    disk::write(&file, &serde_json::to_vec(&call)?)?;
    Ok(std::process::ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_kept_is_what_cargo_named() {
        let built = Built {
            folder: PathBuf::new(),
            profile: OsString::new(),
            units: ["engine_api".to_owned()].into(),
            hashes: ["0123456789abcdef".to_owned()].into(),
        };
        assert!(built.has("libhelio-0123456789abcdef.rlib"));
        // A shared library has no hash in its name.
        assert!(built.has("libengine_api.so"));
        assert!(!built.has("libengine_other.so"));
        assert!(!built.has("libhelio-fedcba9876543210.rlib"));
    }

    #[test]
    fn a_unit_is_told_by_its_file_and_its_hash() {
        assert_eq!(
            unit_of("libhelio-1f2e3d4c5b6a7988.rlib"),
            "helio-1f2e3d4c5b6a7988"
        );
        assert_eq!(
            unit_of("helio-1f2e3d4c5b6a7988.d"),
            "helio-1f2e3d4c5b6a7988"
        );
        assert_eq!(unit_of("libc-1f2e3d4c5b6a7988"), "libc-1f2e3d4c5b6a7988");
        assert_eq!(hash_of("helio-1f2e3d4c5b6a7988"), Some("1f2e3d4c5b6a7988"));
        assert_eq!(hash_of("helio-pass-gbuffer"), None);
    }

    #[test]
    fn a_call_says_what_it_makes() {
        let words = "--crate-name door --crate-type cdylib --crate-type rlib -C opt-level=3 \
                     -C extra-filename=-12 --out-dir /t/deps";
        let mut call = Call {
            compiler: "rustc".into(),
            arguments: words.split_whitespace().map(str::to_owned).collect(),
            folder: "/".into(),
            variables: BTreeMap::new(),
        };
        assert_eq!(call.library(), Some("/t/deps/libdoor-12.rlib".into()));
        assert_eq!(call.codegen("opt-level"), Some("3"));
        assert_eq!(call.codegen("lto"), None);
        call.arguments.retain(|word| word != "rlib");
        assert_eq!(call.library(), None);
    }
}
