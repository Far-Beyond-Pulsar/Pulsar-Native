//! Following the game's source while it runs.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use engine_fs::virtual_fs;

use crate::changes::{self, Change, Sources};
use crate::{Build, CompileError, Game, PatchError, Program};

/// How often the source is looked at. An editor writes a file in steps, so a
/// change counts once two looks see the same.
const LOOK: Duration = Duration::from_millis(100);
/// Patches a game takes before it is started again. None is ever unloaded, so
/// each costs its size in the game's memory and on disk.
const MOST_PATCHES: usize = 200;

type Stamps = BTreeMap<PathBuf, (Option<u128>, u64)>;

/// The source of a game: what is watched, and how it was at a time.
#[derive(Clone, Debug)]
pub struct Watched {
    folder: PathBuf,
    stamps: Stamps,
    sources: Sources,
}

impl Watched {
    /// The source in `folder` as it is. Take it before the build: a change made
    /// while it runs is then seen.
    pub fn new(folder: &Path) -> anyhow::Result<Self> {
        Ok(Self {
            folder: folder.to_owned(),
            stamps: stamps(folder),
            sources: changes::read(folder)?,
        })
    }

    /// Whether there is no source at all.
    pub fn is_empty(&self) -> bool {
        self.sources.is_empty()
    }

    /// Whether the source was written since [`next`](Self::next) gave it.
    fn is_outdated(&self) -> bool {
        stamps(&self.folder) != self.stamps
    }

    /// Wait for the source to change; `None` when `stop` says to give up.
    fn next(&mut self, stop: &dyn Fn() -> bool) -> Option<Sources> {
        let mut seen = self.stamps.clone();
        while !stop() {
            let now = stamps(&self.folder);
            if now == seen && now != self.stamps {
                self.stamps = now;
                // Gone again between the two: the next look sees that.
                if let Ok(sources) = changes::read(&self.folder) {
                    return Some(sources);
                }
            }
            seen = stamps(&self.folder);
            std::thread::sleep(LOOK);
        }
        None
    }
}

/// When each Rust file below `folder` was written, and its size. A file that is
/// gone between two looks at it is seen by the next call.
fn stamps(folder: &Path) -> Stamps {
    changes::rust_files(folder)
        .unwrap_or_default()
        .into_iter()
        .map(|(path, about)| (path, (about.modified_ns, about.size)))
        .collect()
}

/// What became of an edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The game runs it.
    Patched {
        /// From the source at rest to the game's answer.
        took: Duration,
    },
    /// It does not compile. The game goes on as it was.
    Errors(CompileError),
    /// It compiles, and needs a new start: why.
    Restart(String),
    /// The game ended, or the wait was called off.
    Ended,
}

/// A running game and its source.
pub struct Session {
    program: Program,
    game: Game,
    build: Build,
    /// The source the game runs.
    watched: Watched,
    /// Where the patches go.
    folder: PathBuf,
    patches: usize,
    /// An engine crate that was compiled again since the game was built. Kept
    /// over the edits that came to nothing: Cargo says it only once.
    other: Option<String>,
}

impl Session {
    /// Follow `game`, which is `program` made by `build` from `watched`. `folder`
    /// is emptied: it holds the patches of one game.
    pub fn new(
        program: Program,
        game: Game,
        build: Build,
        watched: Watched,
        folder: &Path,
    ) -> Result<Self, PatchError> {
        if virtual_fs::is_dir(folder) {
            virtual_fs::delete_path(folder).map_err(|error| PatchError::file(folder, error))?;
        }
        Ok(Self {
            program,
            game,
            build,
            watched,
            folder: folder.to_owned(),
            patches: 0,
            other: None,
        })
    }

    /// Wait for the next edit and bring it into the game. `sync` writes the
    /// crates Cargo compiles again, for files that came or went.
    pub fn next(
        &mut self,
        stop: &dyn Fn() -> bool,
        sync: &dyn Fn() -> Result<(), String>,
    ) -> Outcome {
        loop {
            let ended = || stop() || self.game.is_gone();
            let running = self.watched.sources.clone();
            let Some(sources) = self.watched.next(&ended) else {
                return Outcome::Ended;
            };
            let started = Instant::now();
            let change = changes::compare(&running, &sources);
            tracing::debug!(?change, "The game's source changed");
            if change == Change::Nothing {
                self.watched.sources = sources;
                continue;
            }
            if let Err(error) = sync() {
                return Outcome::Errors(CompileError::Cargo(error));
            }
            let compiled = self.build.compile();
            self.other = self.other.take().or(compiled.other);
            // Written again since it was compared: Cargo may have compiled what
            // nobody has looked at, a field more for example, which must not
            // reach the running game. The newest source is compared and compiled.
            if self.watched.is_outdated() {
                continue;
            }
            let library = match compiled.library {
                Ok(library) => library,
                Err(error) => return Outcome::Errors(error),
            };
            let why = match (change, self.other.take()) {
                (Change::Restart(why), _) => why,
                // The new code is for data and functions the game does not have.
                (_, Some(other)) => format!("{other} changed too"),
                _ if self.patches >= MOST_PATCHES => {
                    format!("the game took {MOST_PATCHES} patches")
                }
                _ => match self.patch(&library) {
                    Ok(()) => {
                        self.watched.sources = sources;
                        return Outcome::Patched {
                            took: started.elapsed(),
                        };
                    }
                    Err(_) if self.game.is_gone() => return Outcome::Ended,
                    Err(why) => why,
                },
            };
            return Outcome::Restart(why);
        }
    }

    fn patch(&mut self, library: &Path) -> Result<(), String> {
        self.patches += 1;
        let folder = self.folder.join(self.patches.to_string());
        let table = self
            .program
            .patch(library, self.game.main(), &folder)
            .map_err(|error| error.to_string())?;
        self.game.patch(table)
    }

    /// Save the game into `folder` and end it, for a new build to go on from.
    /// The error says why it could not save; it ends all the same. `false` when
    /// it is still there after `patience`.
    pub fn hand_over(mut self, folder: &Path, patience: Duration) -> (Result<(), String>, bool) {
        let saved = self.game.save(folder);
        (saved, self.game.quit(patience))
    }
}

#[cfg(test)]
mod tests {
    use pulsar_game_link::Link;
    use pulsar_hot_reload::{FromGame, ToGame};

    use super::*;
    use crate::Listener;

    #[test]
    fn a_change_is_seen_once_it_is_at_rest_also_one_made_before_the_wait() {
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("deep/door.rs");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, "fn a() {}").unwrap();
        std::fs::write(folder.path().join("notes.txt"), "").unwrap();
        let mut watched = Watched::new(folder.path()).unwrap();
        assert_eq!(watched.sources.len(), 1);

        std::fs::write(&file, "fn a() { b() }").unwrap();
        let seen = watched.next(&|| false).unwrap();
        assert_eq!(seen[Path::new("deep/door.rs")], "fn a() { b() }");
        assert!(!watched.is_outdated());

        // What is written while Cargo compiles is not what was compared.
        std::fs::write(&file, "struct Door { open: bool }").unwrap();
        assert!(watched.is_outdated());
        let seen = watched.next(&|| false).unwrap();
        assert_eq!(
            seen[Path::new("deep/door.rs")],
            "struct Door { open: bool }"
        );
        assert!(!watched.is_outdated());

        let until = Instant::now() + LOOK * 4;
        assert!(watched.next(&|| Instant::now() > until).is_none());
    }

    /// A game that says hello and hands over whatever it is told.
    fn game(address: &str) -> std::sync::mpsc::Receiver<ToGame> {
        let mut link = Link::connect(address).unwrap();
        link.say(&FromGame::Hello { main: 0x1000 }).unwrap();
        let (told, heard) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(message)) = link.hear::<ToGame>() {
                if told.send(message).is_err() {
                    return;
                }
            }
        });
        heard
    }

    /// Code edited into a compile error while the game runs never reaches the
    /// game: it hears nothing and goes on with what it has. The next edit that
    /// compiles is acted on.
    #[test]
    fn code_that_does_not_compile_leaves_the_running_game_alone() {
        let project = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = project.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        write(
            "Cargo.toml",
            "[package]\nname = \"game_code\"\nversion = \"0.0.0\"\nedition = \"2021\"\n\n[workspace]\n",
        );
        write("src/lib.rs", "pub struct Door {\n    pub speed: f32,\n}\n");
        let target = project.path().join("target").display().to_string();
        let build = Build {
            args: Vec::new(),
            envs: vec![("CARGO_TARGET_DIR".into(), target)],
            folder: project.path().to_owned(),
            code: "game_code".into(),
        };
        let watched = Watched::new(&project.path().join("src")).unwrap();
        assert!(build.compile().library.is_ok());

        let listener = Listener::new().unwrap();
        let heard = game(&listener.link().unwrap());
        let running = listener.wait(&|| false).unwrap();
        // This test's own binary stands in for the program: nothing here gets as
        // far as patching it.
        let program = Program::read(&std::env::current_exe().unwrap()).unwrap();
        let patches = project.path().join("patches");
        let mut session = Session::new(program, running, build, watched, &patches).unwrap();

        write(
            "src/lib.rs",
            "pub struct Door {\n    pub speed: f32\n    pub locked\n}\n",
        );
        let outcome = session.next(&|| false, &|| Ok(()));
        assert!(
            matches!(outcome, Outcome::Errors(CompileError::Errors(ref errors)) if !errors.is_empty()),
            "{outcome:?}"
        );
        assert!(heard.try_recv().is_err(), "the game was told something");

        write(
            "src/lib.rs",
            "pub struct Door {\n    pub speed: f32,\n    pub locked: bool,\n}\n",
        );
        let outcome = session.next(&|| false, &|| Ok(()));
        assert!(matches!(outcome, Outcome::Restart(_)), "{outcome:?}");
    }
}
