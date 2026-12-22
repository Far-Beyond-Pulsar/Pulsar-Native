//! The object files of a compiled crate, made ready to be linked into a patch.

use std::collections::BTreeSet;
use std::path::Path;

use engine_fs::virtual_fs;
use object::read::archive::ArchiveFile;
use object::{Object as _, ObjectSymbol as _, SymbolKind};

use crate::PatchError;

/// The object files of the game's crate.
#[derive(Debug, Default)]
pub(crate) struct Objects {
    /// Name and content, in the archive's order.
    pub files: Vec<(String, Vec<u8>)>,
    /// What they define for each other.
    pub defined: BTreeSet<String>,
    /// The functions among all they define, also those of one file only.
    pub functions: BTreeSet<String>,
    /// What they use and none of them defines.
    pub undefined: BTreeSet<String>,
}

impl Objects {
    /// Of the library (`.rlib`) at `path`.
    pub fn read(path: &Path) -> Result<Self, PatchError> {
        let failed = |error: object::Error| PatchError::file(path, error);
        let bytes = virtual_fs::read_file(path).map_err(|error| PatchError::file(path, error))?;
        let archive = ArchiveFile::parse(&*bytes).map_err(failed)?;
        let mut objects = Self::default();
        for member in archive.members() {
            let member = member.map_err(failed)?;
            let name = String::from_utf8_lossy(member.name()).into_owned();
            // The other member is the crate's metadata.
            if !name.ends_with(".o") {
                continue;
            }
            let mut content = member.data(&*bytes).map_err(failed)?.to_vec();
            objects.note_symbols(&content).map_err(failed)?;
            silence_initializers(&mut content).map_err(failed)?;
            objects.files.push((name, content));
        }
        if objects.files.is_empty() {
            return Err(PatchError::file(path, "it holds no code"));
        }
        let Self {
            defined, undefined, ..
        } = &mut objects;
        undefined.retain(|name| !defined.contains(name));
        Ok(objects)
    }

    fn note_symbols(&mut self, content: &[u8]) -> object::Result<()> {
        for symbol in object::File::parse(content)?.symbols() {
            let name = symbol.name()?;
            if name.is_empty() {
                continue;
            }
            if symbol.is_undefined() {
                self.undefined.insert(name.to_owned());
                continue;
            }
            if symbol.is_global() {
                self.defined.insert(name.to_owned());
            }
            if symbol.kind() == SymbolKind::Text {
                self.functions.insert(name.to_owned());
            }
        }
        Ok(())
    }
}

/// Keep what `content` runs when it is loaded from running: the crate registered
/// its classes with the engine when the program started, and a second
/// registration would be a second class of the same name.
///
/// The list of functions to run is a section with a name the linker knows. The
/// section is renamed in place, so nothing else in the file moves.
fn silence_initializers(content: &mut [u8]) -> object::Result<()> {
    use object::read::coff::CoffHeader as _;
    use object::read::elf::{FileHeader as _, SectionHeader as _};
    use object::{elf, pe, LittleEndian as LE};

    enum Edit {
        Elf(usize),
        Coff(usize),
    }

    // Read first, write after: the sections borrow the content.
    let start = content.as_ptr() as usize;
    let mut edits = Vec::new();
    match object::FileKind::parse(&*content)? {
        object::FileKind::Elf64 => {
            let header = elf::FileHeader64::<LE>::parse(&*content)?;
            for section in header.section_headers(LE, &*content)? {
                if section.sh_type(LE) == elf::SHT_INIT_ARRAY {
                    edits.push(Edit::Elf(std::ptr::from_ref(section) as usize - start));
                }
            }
        }
        object::FileKind::Coff => {
            let mut offset = 0;
            let header = pe::ImageFileHeader::parse(&*content, &mut offset)?;
            for section in header.sections(&*content, offset)?.iter() {
                // C++ and Rust initializers: `.CRT$XCA` to `.CRT$XCZ`.
                if section.name.starts_with(b".CRT$XC") {
                    edits.push(Edit::Coff(std::ptr::from_ref(section) as usize - start));
                }
            }
        }
        _ => {}
    }
    for edit in edits {
        match edit {
            // The name starts a byte later (no leading dot), and it is data.
            Edit::Elf(at) => {
                let name = u32::from_le_bytes(four(content, at)) + 1;
                content[at..at + 4].copy_from_slice(&name.to_le_bytes());
                content[at + 4..at + 8].copy_from_slice(&elf::SHT_PROGBITS.to_le_bytes());
            }
            Edit::Coff(at) => content[at..at + 8].copy_from_slice(b".rdata$x"),
        }
    }
    Ok(())
}

fn four(content: &[u8], at: usize) -> [u8; 4] {
    [
        content[at],
        content[at + 1],
        content[at + 2],
        content[at + 3],
    ]
}
