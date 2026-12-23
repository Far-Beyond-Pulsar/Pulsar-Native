//! Compiling the game's code alone, as the build of the running game did.

use std::io::{BufRead as _, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The build of the running game: what Cargo was told.
#[derive(Clone, Debug)]
pub struct Build {
    /// The arguments of `cargo build`: profile, features, packages.
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
    /// Where Cargo ran.
    pub folder: PathBuf,
    /// The package of the game's code.
    pub code: String,
}

/// What compiling the code's crate came to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Compiled {
    /// The library (`.rlib`).
    pub library: Result<PathBuf, CompileError>,
    /// Another crate that had to be compiled again for it: the running game has
    /// that one as it was. Cargo says so once, also when the code's own crate
    /// then does not compile.
    pub other: Option<String>,
}

/// Why the code did not compile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CompileError {
    /// The compiler's errors, as it words them.
    Errors(Vec<String>),
    /// Cargo itself failed.
    Cargo(String),
}

impl Build {
    /// Compile the code's crate and nothing that links it. The other packages of the build are named too, so that
    /// Cargo gives every crate the features it had: with others it would compile
    /// the engine again.
    pub fn compile(&self) -> Compiled {
        let mut found = Found::default();
        let library = self.library(&mut found);
        Compiled {
            library,
            other: found.other,
        }
    }

    fn library(&self, found: &mut Found) -> Result<PathBuf, CompileError> {
        let cargo = |error: std::io::Error| CompileError::Cargo(format!("cargo: {error}"));
        let mut child = Command::new("cargo")
            .arg("build")
            .args(self.args.iter().take_while(|arg| *arg != "--"))
            .args(["--package", &self.code, "--lib", "--message-format", "json"])
            .envs(self.envs.iter().map(|(name, value)| (name, value)))
            .current_dir(&self.folder)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(cargo)?;
        // Read beside the messages: a full pipe would stop Cargo.
        let stderr = child.stderr.take();
        let complaints = std::thread::scope(|scope| {
            let complaints = scope.spawn(move || {
                let mut text = String::new();
                if let Some(mut stderr) = stderr {
                    let _ = stderr.read_to_string(&mut text);
                }
                text
            });
            if let Some(stdout) = child.stdout.take() {
                for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                    found.message(&line, &self.code);
                }
            }
            complaints.join().unwrap_or_default()
        });
        let status = child.wait().map_err(cargo)?;
        if !found.errors.is_empty() {
            return Err(CompileError::Errors(std::mem::take(&mut found.errors)));
        }
        match found.library.take() {
            Some(library) if status.success() => Ok(library),
            _ => Err(CompileError::Cargo(complaints.trim().to_owned())),
        }
    }
}

/// What Cargo's messages said.
#[derive(Default)]
struct Found {
    library: Option<PathBuf>,
    other: Option<String>,
    errors: Vec<String>,
}

impl Found {
    fn message(&mut self, line: &str, code: &str) {
        let Ok(message) = serde_json::from_str::<serde_json::Value>(line) else {
            return;
        };
        match message["reason"].as_str() {
            Some("compiler-artifact") if message["target"]["name"] == code => {
                self.library = message["filenames"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(serde_json::Value::as_str)
                    .map(Path::new)
                    .find(|file| {
                        file.extension()
                            .is_some_and(|extension| extension == "rlib")
                    })
                    .map(Path::to_owned);
            }
            Some("compiler-artifact") if message["fresh"] == false => {
                self.other = message["target"]["name"].as_str().map(str::to_owned);
            }
            Some("compiler-message") if message["message"]["level"] == "error" => {
                self.errors
                    .extend(message["message"]["rendered"].as_str().map(str::to_owned));
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_library_and_the_errors_are_found_in_cargos_messages() {
        let mut found = Found::default();
        for line in [
            "not a message",
            r#"{"reason":"compiler-artifact","target":{"name":"engine"},"filenames":["/t/libengine.rlib"]}"#,
            r#"{"reason":"compiler-artifact","target":{"name":"game_code"},"filenames":["/t/libgame_code.rmeta","/t/libgame_code.rlib"]}"#,
            r#"{"reason":"compiler-message","message":{"level":"warning","rendered":"unused"}}"#,
            r#"{"reason":"compiler-message","message":{"level":"error","rendered":"no `x`"}}"#,
        ] {
            found.message(line, "game_code");
        }
        assert_eq!(
            found.library.as_deref(),
            Some(Path::new("/t/libgame_code.rlib"))
        );
        assert_eq!(found.errors, ["no `x`"]);
        assert_eq!(found.other, None);
    }

    #[test]
    fn a_new_engine_crate_is_noticed() {
        let mut found = Found::default();
        for (name, fresh) in [("game_code", false), ("glam", true), ("engine", false)] {
            let line = format!(
                r#"{{"reason":"compiler-artifact","fresh":{fresh},"target":{{"name":"{name}"}},"filenames":[]}}"#
            );
            found.message(&line, "game_code");
        }
        assert_eq!(found.other.as_deref(), Some("engine"));
    }
}
