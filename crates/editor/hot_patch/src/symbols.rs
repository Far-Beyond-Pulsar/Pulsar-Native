//! The symbols of a program and of a patch, by name.
//!
//! Adapted from `dioxus-cli` 0.7.12, `src/build/patch.rs`
//! (<https://github.com/DioxusLabs/dioxus>, MIT OR Apache-2.0).

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use engine_fs::{virtual_fs, ReadSeek};
use object::{Object as _, ObjectSymbol as _, SymbolKind};

use crate::PatchError;

/// A symbol a program or library defines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Symbol {
    /// As the file says, before the system loads it somewhere else.
    pub address: u64,
    pub kind: Kind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Function,
    Data,
    /// A thread local: its address means something else.
    ThreadLocal,
}

/// The file as the reader wants it: it has several hundred megabytes, and is
/// read in parts.
struct Pdb(Box<dyn ReadSeek>);

impl std::fmt::Debug for Pdb {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Pdb")
    }
}

impl Read for Pdb {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(into)
    }
}

impl Seek for Pdb {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(to)
    }
}

/// What a program or library defines, by name.
#[derive(Debug, Default)]
pub(crate) struct Symbols(HashMap<String, Symbol>);

impl Symbols {
    /// Of the program or library at `path`.
    pub fn read(path: &Path) -> Result<Self, PatchError> {
        let bytes = virtual_fs::read_file(path).map_err(|error| PatchError::file(path, error))?;
        let file = object::File::parse(&*bytes).map_err(|error| PatchError::file(path, error))?;
        let symbols = if file.format() == object::BinaryFormat::Pe {
            drop(bytes);
            Self::of_pdb(&path.with_extension("pdb"))?
        } else {
            Self::of_object(&file)
        };
        if symbols.0.is_empty() {
            return Err(PatchError::file(path, "it was built without symbols"));
        }
        Ok(symbols)
    }

    fn of_object(file: &object::File<'_>) -> Self {
        let defined = file.symbols().filter(|symbol| symbol.is_definition());
        Self(
            defined
                .filter_map(|symbol| {
                    let kind = match symbol.kind() {
                        SymbolKind::Text => Kind::Function,
                        SymbolKind::Tls => Kind::ThreadLocal,
                        SymbolKind::Data | SymbolKind::Unknown => Kind::Data,
                        _ => return None,
                    };
                    let address = symbol.address();
                    Some((symbol.name().ok()?.to_owned(), Symbol { address, kind }))
                })
                .collect(),
        )
    }

    fn of_pdb(path: &Path) -> Result<Self, PatchError> {
        use pdb::FallibleIterator as _;

        let failed = |error: pdb::Error| PatchError::file(path, error);
        let file = virtual_fs::open_read(path).map_err(|error| PatchError::file(path, error))?;
        let mut file = pdb::PDB::open(Pdb(file)).map_err(failed)?;
        let globals = file.global_symbols().map_err(failed)?;
        let addresses = file.address_map().map_err(failed)?;
        let mut symbols = HashMap::new();
        let mut all = globals.iter();
        while let Some(symbol) = all.next().map_err(failed)? {
            // A kind of symbol the reader does not know is nothing we use.
            let Ok(pdb::SymbolData::Public(public)) = symbol.parse() else {
                continue;
            };
            // None: not in the image.
            let Some(address) = public.offset.to_rva(&addresses) else {
                continue;
            };
            let kind = if public.function || public.code {
                Kind::Function
            } else {
                Kind::Data
            };
            symbols.insert(
                public.name.to_string().into_owned(),
                Symbol {
                    address: address.0.into(),
                    kind,
                },
            );
        }
        Ok(Self(symbols))
    }

    pub fn get(&self, name: &str) -> Option<Symbol> {
        self.0.get(name).copied()
    }

    /// The program's entry, which its place in memory is told by.
    pub fn main(&self, path: &Path) -> Result<u64, PatchError> {
        self.get("main")
            .map(|symbol| symbol.address)
            .ok_or_else(|| PatchError::file(path, "it has no `main`"))
    }
}

/// The shared libraries the program at `path` was linked with that are the
/// engine's: those beside it. A patch is linked with them too. On Windows, their
/// import libraries.
pub(crate) fn engine_libraries(program: &Path) -> Result<Vec<PathBuf>, PatchError> {
    let bytes = virtual_fs::read_file(program).map_err(|error| PatchError::file(program, error))?;
    let file = object::File::parse(&*bytes).map_err(|error| PatchError::file(program, error))?;
    let folder = program.parent().unwrap_or(Path::new("."));
    let mut libraries = Vec::new();
    for name in needed(&file).map_err(|error| PatchError::file(program, error))? {
        let name = name.rsplit(['/', '\\']).next().unwrap_or(&name);
        let name = if file.format() == object::BinaryFormat::Pe {
            format!("{name}.lib")
        } else {
            name.to_owned()
        };
        libraries.extend(
            [folder.join(&name), folder.join("deps").join(&name)]
                .into_iter()
                .find(|library| virtual_fs::is_file(library)),
        );
    }
    Ok(libraries)
}

/// The names of the libraries `file` loads.
fn needed(file: &object::File<'_>) -> object::Result<Vec<String>> {
    use object::read::elf::{Dyn as _, FileHeader as _};

    let text = |name: &[u8]| String::from_utf8_lossy(name).into_owned();
    if let object::File::Elf64(elf) = file {
        let (endian, data) = (elf.endian(), elf.data());
        let sections = elf.elf_header().sections(endian, data)?;
        let Some((entries, link)) = sections.dynamic(endian, data)? else {
            return Ok(Vec::new());
        };
        let strings = sections.strings(endian, data, link)?;
        return entries
            .iter()
            .filter(|entry| {
                i64::from(entry.tag32(endian).unwrap_or_default()) == object::elf::DT_NEEDED
            })
            .map(|entry| Ok(text(entry.string(endian, strings)?)))
            .collect();
    }
    let mut names: Vec<String> = file
        .imports()?
        .iter()
        .map(|import| text(import.library()))
        .collect();
    names.sort();
    names.dedup();
    Ok(names)
}
