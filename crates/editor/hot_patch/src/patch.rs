//! Building a patch: the game's crate as it is now, as a library the running
//! game loads.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use engine_fs::virtual_fs;
use pulsar_hot_reload::{AddressMap, JumpTable};

use crate::objects::Objects;
use crate::stand_ins::stand_ins;
use crate::symbols::{engine_libraries, Kind, Symbols};
use crate::PatchError;

/// The crate a patch is linked as. `subsecond` tells where the library was
/// loaded by its `main`.
const SOURCE: &str = "#[no_mangle]\npub extern \"C\" fn main() {}\n";

/// Most missing symbols named in an error.
const NAMED: usize = 5;

/// A program that was built to be patched, and its symbols.
pub struct Program {
    path: PathBuf,
    symbols: Symbols,
    main: u64,
    libraries: Vec<PathBuf>,
}

impl Program {
    /// Read the program at `path`. It is read once, and patched many times: it
    /// has several hundred thousand symbols.
    pub fn read(path: &Path) -> Result<Self, PatchError> {
        let symbols = Symbols::read(path)?;
        let main = symbols.main(path)?;
        Ok(Self {
            path: path.to_owned(),
            symbols,
            main,
            libraries: engine_libraries(path)?,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Build the library that replaces the program's functions with those of the
    /// compiled crate at `library` (an `.rlib`), and say which replaces which.
    /// `main` is where the program's `main` is in the process to patch. The files
    /// go into `folder`, which must be new for each patch: a system does not load
    /// a second library of one name.
    pub fn patch(&self, library: &Path, main: u64, folder: &Path) -> Result<JumpTable, PatchError> {
        let slide = main
            .checked_sub(self.main)
            .ok_or_else(|| PatchError::file(&self.path, "the running game is another program"))?;
        let objects = Objects::read(library)?;
        let write = |name: &str, content: &[u8]| {
            let path = folder.join(name);
            virtual_fs::write_file(&path, content)
                .map(|()| path.clone())
                .map_err(|error| PatchError::file(&path, error))
        };
        virtual_fs::create_dir_all(folder).map_err(|error| PatchError::file(folder, error))?;
        let mut inputs = vec![write(
            "program.o",
            &stand_ins(&objects, &self.symbols, slide)?,
        )?];
        for (index, (_, content)) in objects.files.iter().enumerate() {
            inputs.push(write(&format!("game{index}.o"), content)?);
        }
        inputs.extend(self.libraries.iter().cloned());
        let source = write("patch.rs", SOURCE.as_bytes())?;
        let patch = link(&source, &inputs, folder)?;
        let table = self.table(&objects, patch);
        for input in inputs.iter().filter(|input| input.starts_with(folder)) {
            let _ = virtual_fs::delete_path(input);
        }
        table
    }

    /// Which function of the program each function of `patch` replaces.
    fn table(&self, objects: &Objects, patch: PathBuf) -> Result<JumpTable, PatchError> {
        let new = Symbols::read(&patch)?;
        let mut replaced: BTreeMap<u64, (u64, &str)> = BTreeMap::new();
        for name in &objects.functions {
            let (Some(old), Some(new)) = (self.symbols.get(name), new.get(name)) else {
                continue;
            };
            if (old.kind, new.kind) != (Kind::Function, Kind::Function) {
                continue;
            }
            // The compiler makes one function of several that are the same. Once
            // they differ, their one address no longer says which is meant.
            let entry = replaced.entry(old.address).or_insert((new.address, name));
            if entry.0 != new.address {
                return Err(PatchError::Merged(entry.1.to_owned(), name.clone()));
            }
        }
        if replaced.is_empty() {
            return Err(PatchError::file(
                &self.path,
                "none of the game's functions are in it",
            ));
        }
        Ok(JumpTable {
            new_base_address: new.main(&patch)?,
            aslr_reference: self.main,
            map: AddressMap::from_iter(replaced.into_iter().map(|(old, (new, _))| (old, new))),
            lib: patch,
            ifunc_count: 0,
        })
    }
}

/// Link `inputs` into a library with the empty crate at `source`. The compiler
/// does it, since it knows this machine's linker and the C and Rust libraries.
fn link(source: &Path, inputs: &[PathBuf], folder: &Path) -> Result<PathBuf, PatchError> {
    let library = folder.join(format!("patch{}", std::env::consts::DLL_SUFFIX));
    let mut rustc = Command::new("rustc");
    rustc
        .current_dir(folder)
        .args([
            "--crate-type",
            "cdylib",
            "--edition",
            "2021",
            "--crate-name",
            "patch",
        ])
        // The game loads its standard library as a shared one: the same.
        .args(["-C", "prefer-dynamic"])
        // On Windows the symbols are in the .pdb this asks for.
        .args(["-C", "debuginfo=0", "-C", "strip=none"])
        .arg("-o")
        .arg(&library)
        .arg(source);
    if cfg!(windows) {
        // Nothing may be left out or made one: the game looks for all of them.
        // Without the second one MSVC's linker would link it incrementally, with
        // jumps in front of the functions.
        rustc.args(["-C", "link-args=/OPT:NOREF,NOICF /INCREMENTAL:NO"]);
    } else {
        // What the program does not have is an error here, not when it is called.
        rustc.args(["-C", "link-arg=-Wl,-z,defs", "-C", "link-dead-code"]);
    }
    for input in inputs {
        let mut argument = std::ffi::OsString::from("link-arg=");
        argument.push(input);
        rustc.arg("-C").arg(argument);
    }
    let said = rustc
        .output()
        .map_err(|error| PatchError::Link(format!("rustc: {error}")))?;
    if said.status.success() {
        return Ok(library);
    }
    let said = String::from_utf8_lossy(&said.stderr).into_owned();
    let missing = missing_symbols(&said);
    Err(if missing.is_empty() {
        PatchError::Link(said)
    } else {
        PatchError::Missing(missing)
    })
}

/// The symbols a linker says nothing defines.
fn missing_symbols(said: &str) -> Vec<String> {
    let mut missing: Vec<String> = said
        .lines()
        .filter_map(|line| {
            // lld, GNU ld.
            let name = line
                .split_once("undefined symbol: ")
                .or_else(|| line.split_once("undefined reference to "))
                .map(|(_, name)| name)
                // link.exe, which writes in the language of its Visual Studio:
                // the symbol is the first word there that is no prose.
                .or_else(|| {
                    line.split_once("LNK2019: ")
                        .or_else(|| line.split_once("LNK2001: "))
                        .and_then(|(_, said)| said.split(' ').find(|word| word.contains('_')))
                })?;
            Some(name.trim_matches(['`', '\'', '"', ' ']).to_owned())
        })
        .collect();
    missing.sort();
    missing.dedup();
    missing.truncate(NAMED);
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_symbols_are_read_from_every_linker() {
        assert_eq!(
            missing_symbols(
                "rust-lld: error: undefined symbol: engine::raycast\n>>> referenced by game.rs\n\
                 rust-lld: error: undefined symbol: engine::raycast\n"
            ),
            ["engine::raycast"]
        );
        assert_eq!(
            missing_symbols("ld: game0.o: undefined reference to `engine_raycast'"),
            ["engine_raycast"]
        );
        assert_eq!(
            missing_symbols(
                "game0.o : error LNK2019: unresolved external symbol engine_raycast referenced in \
                 function tick"
            ),
            ["engine_raycast"]
        );
        assert_eq!(
            missing_symbols(
                "game0.o : error LNK2001: símbolo externo não resolvido engine_raycast\n\
                 game0.o : error LNK2019: símbolo externo não resolvido engine_sweep \
                 referenciado na função tick"
            ),
            ["engine_raycast", "engine_sweep"]
        );
        assert!(missing_symbols("error: linker `cc` not found").is_empty());
    }
}
