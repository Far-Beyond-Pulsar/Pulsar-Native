//! Compiling one crate the way the running program's build did, and nothing
//! else.
//!
//! The crate is compiled from a copy of its folder that holds the text that was
//! looked at, not what an editor saves meanwhile. The copy's name is mapped back,
//! so the code says it came from the real folder.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context as _, Result};
use source_changes::Sources;

use crate::disk;
use crate::packages::Package;
use crate::snapshot::Call;

/// A crate that was edited, and all that compiling it again takes.
#[derive(Debug)]
pub struct Workshop {
    call: Call,
    package: Package,
    /// The copy of the package's folder.
    copy: PathBuf,
    /// What is in the copy.
    sources: Sources,
    /// Where the compiler writes, one folder for each time.
    folder: PathBuf,
    times: usize,
}

/// The compiler's own words, when the code is not right.
#[derive(Debug)]
pub struct Errors(pub String);

impl Workshop {
    /// For `package`, which `call` compiles, with the `sources` the program was
    /// built from.
    pub fn new(call: &Call, package: &Package, sources: &Sources, folder: &Path) -> Result<Self> {
        let copy = folder.join("source");
        link_folder(&package.folder, &copy)?;
        let mut workshop = Self {
            call: call.clone(),
            package: package.clone(),
            copy,
            sources: Sources::new(),
            folder: folder.to_owned(),
            times: 0,
        };
        workshop.write(sources)?;
        Ok(workshop)
    }

    /// Whether a program built by this call has other code than this compiles
    /// from the same source: it was optimised as a whole.
    pub fn compiles_differently(&self) -> bool {
        let level = self.call.codegen("opt-level").unwrap_or("0");
        level != "0" || self.call.codegen("lto").is_some()
    }

    /// Compile `sources`; the library, or what the compiler has to say.
    pub fn compile(&mut self, sources: &Sources) -> Result<Result<PathBuf, Errors>> {
        self.write(sources)?;
        self.times += 1;
        let out = self.folder.join(self.times.to_string());
        disk::create(&out)?;
        // In a file, as Windows limits how long a command is.
        let arguments = out.join("arguments");
        disk::write(&arguments, self.arguments(&out)?.join("\n").as_bytes())?;
        let output = Command::new(&self.call.compiler)
            .arg(format!("@{}", arguments.display()))
            .envs(&self.call.variables)
            // The pipes it names were Cargo's.
            .env_remove("CARGO_MAKEFLAGS")
            .current_dir(&self.call.folder)
            .stdin(Stdio::null())
            .output()
            .with_context(|| self.call.compiler.clone())?;
        if !output.status.success() {
            let words = String::from_utf8_lossy(&output.stderr).into_owned();
            return Ok(Err(Errors(words)));
        }
        let library = self.call.library().context("the call makes no library")?;
        Ok(Ok(out.join(library.file_name().unwrap_or_default())))
    }

    fn arguments(&self, out: &Path) -> Result<Vec<String>> {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let mut arguments = Vec::new();
        let mut words = self.call.arguments.iter();
        while let Some(word) = words.next() {
            match word.as_str() {
                "--crate-type" | "--out-dir" => {
                    words.next();
                }
                "-C" => {
                    let option = words.next().map_or("", String::as_str);
                    let name = option.split('=').next().unwrap_or(option);
                    if !matches!(
                        name,
                        "incremental" | "lto" | "debuginfo" | "split-debuginfo" | "strip"
                    ) {
                        arguments.extend(["-C".to_owned(), option.to_owned()]);
                    }
                }
                word if word.starts_with("--emit") => {}
                word if word.starts_with("--error-format") || word.starts_with("--json") => {}
                // Lints were looked at by the build, and are again by the next.
                word if ["--allow", "--warn", "--deny", "--forbid"]
                    .iter()
                    .any(|lint| word.starts_with(lint)) => {}
                word if word.ends_with(".rs") && !word.starts_with('-') => {
                    let file = self.call.folder.join(word);
                    let inside = file.strip_prefix(&self.package.folder)?;
                    arguments.push(text(&self.copy.join(inside)));
                }
                word => arguments.push(word.to_owned()),
            }
        }
        // As the build named the files, from the folder it ran in.
        let folder = &self.package.folder;
        let named = folder.strip_prefix(&self.call.folder).unwrap_or(folder);
        arguments.extend([
            "--crate-type=rlib".to_owned(),
            "--emit=link".to_owned(),
            "-Awarnings".to_owned(),
            format!("--remap-path-prefix={}={}", text(&self.copy), text(named)),
            format!("--out-dir={}", text(out)),
        ]);
        for option in [
            format!("incremental={}", text(&self.folder.join("incremental"))),
            "debuginfo=0".to_owned(),
            "lto=off".to_owned(),
        ] {
            arguments.extend(["-C".to_owned(), option]);
        }
        Ok(arguments)
    }

    /// Bring the copy to `sources`, writing only what is different.
    fn write(&mut self, sources: &Sources) -> Result<()> {
        let inside = self.package.source.strip_prefix(&self.package.folder)?;
        let root = self.copy.join(inside);
        for (path, text) in sources {
            if self.sources.get(path) != Some(text) {
                disk::write(&root.join(path), text.as_bytes())?;
            }
        }
        self.sources = sources.clone();
        Ok(())
    }

    /// Remove what was compiled here, but for the library `used`.
    pub fn tidy(&self, used: &Path) {
        for time in 1..=self.times {
            let folder = self.folder.join(time.to_string());
            if !used.starts_with(&folder) {
                // Left behind, it is removed with the whole folder.
                let _ = disk::remove(&folder);
            }
        }
    }
}

/// The files of `from` at `to`, but for Rust files, which are written there, and
/// what packages do not compile.
fn link_folder(from: &Path, to: &Path) -> Result<()> {
    disk::create(to)?;
    for entry in disk::list(from)? {
        let (from, to) = (from.join(&entry.name), to.join(&entry.name));
        if entry.is_dir {
            if !matches!(entry.name.as_str(), "target" | ".git" | "node_modules") {
                link_folder(&from, &to)?;
            }
        } else if from.extension().is_some_and(|kind| kind == "rs") {
            disk::copy(&from, &to)?;
        } else {
            disk::link(&from, &to)?;
        }
    }
    Ok(())
}
