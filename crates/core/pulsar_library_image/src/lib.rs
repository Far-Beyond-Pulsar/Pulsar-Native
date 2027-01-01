//! What a Windows library (a Portable Executable image) imports and exports, read
//! from its bytes, and which of its imports another build of the engine's shared
//! libraries does not have.
//!
//! The operating system resolves a library's imports before any code of it runs, and says
//! only "procedure not found" when one is missing. [`diagnose`] compares the image with the
//! libraries the loader would give it and names what is missing: the library, the symbols and
//! the crates they come from. Rust symbol names carry a hash of their crate, so the same source
//! built in another cargo workspace exports other names.
//!
//! Bytes only: the caller finds and reads the files.

/// The names of the libraries `pe` imports (a Portable Executable image), or `None` when it is
/// not one this reads.
pub fn imported_libraries(pe: &[u8]) -> Option<Vec<String>> {
    Some(
        import_slots(pe)?
            .into_iter()
            .map(|(name, _)| name)
            .collect(),
    )
}

/// The parts of a Portable Executable image this reads: where its sections are and its data
/// directories.
struct Image<'a> {
    bytes: &'a [u8],
    sections: usize,
    table: usize,
    directories: usize,
    wide: bool,
}

impl<'a> Image<'a> {
    fn u16_at(&self, at: usize) -> Option<usize> {
        Some(u16::from_le_bytes(self.bytes.get(at..at + 2)?.try_into().ok()?) as usize)
    }

    fn u32_at(&self, at: usize) -> Option<usize> {
        Some(u32::from_le_bytes(self.bytes.get(at..at + 4)?.try_into().ok()?) as usize)
    }

    fn parse(bytes: &'a [u8]) -> Option<Self> {
        if bytes.get(..2)? != b"MZ" {
            return None;
        }
        let mut image = Image {
            bytes,
            sections: 0,
            table: 0,
            directories: 0,
            wide: true,
        };
        let header = image.u32_at(0x3c)?;
        if bytes.get(header..header + 4)? != b"PE\0\0" {
            return None;
        }
        image.sections = image.u16_at(header + 6)?;
        let optional_size = image.u16_at(header + 20)?;
        let optional = header + 24;
        // PE32+ keeps the data directories at 112 bytes into the optional header, PE32 at 96.
        match image.u16_at(optional)? {
            0x20b => image.directories = optional + 112,
            0x10b => {
                image.directories = optional + 96;
                image.wide = false;
            }
            _ => return None,
        }
        image.table = optional + optional_size;
        Some(image)
    }

    /// The RVA and size of data directory `index` (0 exports, 1 imports).
    fn directory(&self, index: usize) -> Option<(usize, usize)> {
        Some((
            self.u32_at(self.directories + index * 8)?,
            self.u32_at(self.directories + index * 8 + 4)?,
        ))
    }

    fn offset(&self, rva: usize) -> Option<usize> {
        (0..self.sections).find_map(|index| {
            let section = self.table + index * 40;
            let virtual_size = self.u32_at(section + 8)?;
            let virtual_address = self.u32_at(section + 12)?;
            let raw_size = self.u32_at(section + 16)?;
            let raw_pointer = self.u32_at(section + 20)?;
            let extent = virtual_size.max(raw_size);
            (rva >= virtual_address && rva < virtual_address + extent)
                .then(|| raw_pointer + (rva - virtual_address))
        })
    }

    /// The NUL-terminated string at `offset` and where it is.
    fn string(&self, offset: usize) -> Option<String> {
        let name = self.bytes.get(offset..)?;
        let end = name.iter().position(|&byte| byte == 0)?;
        Some(String::from_utf8_lossy(&name[..end]).into_owned())
    }

    /// The offsets of the import descriptors (20 bytes each; a zeroed one ends the table).
    fn descriptors(&self) -> Option<Vec<usize>> {
        let (import_rva, _) = self.directory(1)?;
        if import_rva == 0 {
            return Some(Vec::new());
        }
        let mut at = self.offset(import_rva)?;
        let mut out = Vec::new();
        while self.u32_at(at + 12)? != 0 || self.u32_at(at + 16)? != 0 {
            out.push(at);
            at += 20;
            if out.len() > 4096 {
                return None;
            }
        }
        Some(out)
    }
}

/// The imported libraries and where each name is in the file.
pub fn import_slots(pe: &[u8]) -> Option<Vec<(String, usize)>> {
    let image = Image::parse(pe)?;
    image
        .descriptors()?
        .into_iter()
        .map(|descriptor| {
            let name_at = image.offset(image.u32_at(descriptor + 12)?)?;
            Some((image.string(name_at)?, name_at))
        })
        .collect()
}

/// A library `pe` imports and the symbols it imports from it by name (an import by ordinal has no
/// name to compare and is left out).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedLibrary {
    pub name: String,
    pub symbols: Vec<String>,
}

/// The libraries `pe` imports with the symbols it imports from each by name.
pub fn imported_symbols(pe: &[u8]) -> Option<Vec<ImportedLibrary>> {
    let image = Image::parse(pe)?;
    let mut libraries = Vec::new();
    for descriptor in image.descriptors()? {
        let name = image.string(image.offset(image.u32_at(descriptor + 12)?)?)?;
        // The lookup table (the import names table); an image bound without one keeps the names in
        // the address table.
        let lookup = match image.u32_at(descriptor)? {
            0 => image.u32_at(descriptor + 16)?,
            rva => rva,
        };
        let mut at = image.offset(lookup)?;
        let width = if image.wide { 8 } else { 4 };
        let mut symbols = Vec::new();
        loop {
            let entry = if image.wide {
                u64::from_le_bytes(pe.get(at..at + 8)?.try_into().ok()?)
            } else {
                u64::from(u32::from_le_bytes(pe.get(at..at + 4)?.try_into().ok()?))
            };
            if entry == 0 {
                break;
            }
            let by_ordinal = entry >> (width * 8 - 1) & 1 == 1;
            if !by_ordinal {
                // A hint (two bytes) and then the name.
                let hint_name = image.offset((entry & 0x7fff_ffff) as usize)?;
                symbols.push(image.string(hint_name + 2)?);
            }
            at += width;
            if symbols.len() > 1_000_000 {
                return None;
            }
        }
        libraries.push(ImportedLibrary { name, symbols });
    }
    Some(libraries)
}

/// The names `pe` exports (a library's export directory), or `None` when it is not an image this
/// reads. An image that exports nothing has an empty set.
pub fn exported_names(pe: &[u8]) -> Option<std::collections::HashSet<String>> {
    let image = Image::parse(pe)?;
    let (rva, _) = image.directory(0)?;
    if rva == 0 {
        return Some(Default::default());
    }
    let directory = image.offset(rva)?;
    let count = image.u32_at(directory + 24)?;
    let names = image.offset(image.u32_at(directory + 32)?)?;
    let mut out = std::collections::HashSet::with_capacity(count.min(pe.len() / 4));
    for index in 0..count {
        let name_rva = image.u32_at(names + index * 4)?;
        out.insert(image.string(image.offset(name_rva)?)?);
    }
    Some(out)
}

/// What the operating system's loader gives an image that imports a library.
pub enum Provided {
    /// A library of the operating system: resolved without help, not compared.
    System,
    /// The contents of the file the loader finds.
    File(Vec<u8>),
    /// The loader finds it, but it could not be read: not compared.
    Unread,
    /// None of the places the loader looks has it.
    Absent,
}

/// A library an image imports symbols from that the library does not export.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingSymbols {
    /// The library's file name as the image imports it.
    pub library: String,
    /// How many of the image's imports from it it does not export, and the first few.
    pub total: usize,
    pub first: Vec<String>,
    /// The Rust crates all of the missing symbols name, sorted (see [`crate_of`]).
    pub crates: Vec<String>,
}

/// What is wrong with the imports of the image `bytes`, given what the loader finds for each
/// library name: the libraries it finds nowhere, and for the ones it finds, the symbols the image
/// imports by name that the library does not export. Both are empty for bytes that are not an image
/// this reads.
pub fn diagnose(
    bytes: &[u8],
    mut provided: impl FnMut(&str) -> Provided,
) -> (Vec<String>, Vec<MissingSymbols>) {
    let (mut absent, mut stale) = (Vec::new(), Vec::new());
    for library in imported_symbols(bytes).unwrap_or_default() {
        let file = match provided(&library.name) {
            Provided::System | Provided::Unread => continue,
            Provided::Absent => {
                absent.push(library.name);
                continue;
            }
            Provided::File(file) => file,
        };
        if library.symbols.is_empty() {
            continue;
        }
        let Some(exports) = exported_names(&file) else {
            continue;
        };
        let missing: Vec<&String> = library
            .symbols
            .iter()
            .filter(|s| !exports.contains(*s))
            .collect();
        if !missing.is_empty() {
            let crates: std::collections::BTreeSet<String> =
                missing.iter().filter_map(|s| crate_of(s)).collect();
            stale.push(MissingSymbols {
                library: library.name.clone(),
                total: missing.len(),
                first: missing.iter().take(3).map(|s| (*s).clone()).collect(),
                crates: crates.into_iter().collect(),
            });
        }
    }
    (absent, stale)
}

/// The crate a mangled Rust symbol belongs to: the first crate its path names, a standard library
/// one only when it names no other (`<Vec<scene::Row> as Drop>::drop` is about `scene`). `None` for a
/// symbol that is not Rust's.
pub fn crate_of(symbol: &str) -> Option<String> {
    let path = format!("{:#}", rustc_demangle::try_demangle(symbol).ok()?);
    let is_ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut standard = None;
    for (at, _) in path.match_indices("::") {
        let before = &path[..at];
        let start = before
            .char_indices()
            .rev()
            .take_while(|(_, c)| is_ident(*c))
            .last()
            .map(|(start, _)| start);
        // A path's first segment: a name with no `::` in front of it.
        let Some(start) = start.filter(|&start| !before[..start].ends_with("::")) else {
            continue;
        };
        let name = &before[start..];
        if !matches!(name, "core" | "alloc" | "std") {
            return Some(name.to_owned());
        }
        standard.get_or_insert(name);
    }
    standard.map(str::to_owned)
}

/// Images made up in memory, for the tests of what reads them.
#[cfg(any(test, feature = "test-support"))]
pub mod testing {
    const RVA: usize = 0x1000;
    const RAW: usize = 0x200;

    /// A minimal PE32+ image with one section holding an export directory of `exports` and an
    /// import table of `imports` (a library and the names imported from it).
    pub fn fake_pe(exports: &[&str], imports: &[(&str, &[&str])]) -> Vec<u8> {
        let mut d: Vec<u8> = Vec::new();
        let rva = |d: &Vec<u8>| (RVA + d.len()) as u32;
        let cstr = |d: &mut Vec<u8>, s: &str| -> u32 {
            let at = rva(d);
            d.extend_from_slice(s.as_bytes());
            d.push(0);
            at
        };
        let (mut export_rva, mut import_rva) = (0u32, 0u32);
        if !exports.is_empty() {
            let names: Vec<u32> = exports.iter().map(|n| cstr(&mut d, n)).collect();
            let array = rva(&d);
            for n in &names {
                d.extend_from_slice(&n.to_le_bytes());
            }
            export_rva = rva(&d);
            let mut dir = [0u8; 40];
            dir[24..28].copy_from_slice(&(names.len() as u32).to_le_bytes());
            dir[32..36].copy_from_slice(&array.to_le_bytes());
            d.extend_from_slice(&dir);
        }
        if !imports.is_empty() {
            let mut descriptors = Vec::new();
            for (library, symbols) in imports {
                let name = cstr(&mut d, library);
                let entries: Vec<u32> = symbols
                    .iter()
                    .map(|s| {
                        let at = rva(&d);
                        d.extend_from_slice(&[0, 0]);
                        cstr(&mut d, s);
                        at
                    })
                    .collect();
                let thunks = rva(&d);
                for e in &entries {
                    d.extend_from_slice(&u64::from(*e).to_le_bytes());
                }
                d.extend_from_slice(&0u64.to_le_bytes());
                descriptors.push((name, thunks));
            }
            import_rva = rva(&d);
            for (name, thunks) in &descriptors {
                let mut desc = [0u8; 20];
                desc[0..4].copy_from_slice(&thunks.to_le_bytes());
                desc[12..16].copy_from_slice(&name.to_le_bytes());
                desc[16..20].copy_from_slice(&thunks.to_le_bytes());
                d.extend_from_slice(&desc);
            }
            d.extend_from_slice(&[0u8; 20]);
        }
        let mut pe = vec![0u8; RAW];
        pe[..2].copy_from_slice(b"MZ");
        pe[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        pe[0x40..0x44].copy_from_slice(b"PE\0\0");
        pe[0x46..0x48].copy_from_slice(&1u16.to_le_bytes()); // sections
        pe[0x54..0x56].copy_from_slice(&240u16.to_le_bytes()); // optional header size
        pe[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
        let dirs = 0x58 + 112;
        pe[dirs..dirs + 4].copy_from_slice(&export_rva.to_le_bytes());
        pe[dirs + 8..dirs + 12].copy_from_slice(&import_rva.to_le_bytes());
        let section = 0x58 + 240;
        pe[section + 8..section + 12].copy_from_slice(&(d.len() as u32).to_le_bytes());
        pe[section + 12..section + 16].copy_from_slice(&(RVA as u32).to_le_bytes());
        pe[section + 16..section + 20].copy_from_slice(&(d.len() as u32).to_le_bytes());
        pe[section + 20..section + 24].copy_from_slice(&(RAW as u32).to_le_bytes());
        pe.extend_from_slice(&d);
        pe
    }
}

#[cfg(test)]
mod tests {
    use super::testing::fake_pe;
    use super::*;

    const APPLY: &str = "_RNvCsdAnkyP8NXwL_17pulsar_reflection27apply_scene_props_for_class";

    #[test]
    fn imports_are_read_by_symbol_and_exports_by_name() {
        let plugin = fake_pe(
            &[],
            &[
                ("helio_dylib.dll", &["alpha", "beta"]),
                ("kernel32.dll", &["Sleep"]),
            ],
        );
        let libs = imported_symbols(&plugin).unwrap();
        assert_eq!(libs.len(), 2);
        assert_eq!(libs[0].name, "helio_dylib.dll");
        assert_eq!(libs[0].symbols, ["alpha", "beta"]);
        let library = fake_pe(&["alpha", "gamma"], &[]);
        let exports = exported_names(&library).unwrap();
        assert!(
            exports.contains("alpha") && exports.contains("gamma") && !exports.contains("beta")
        );
        assert!(exported_names(&fake_pe(&[], &[])).unwrap().is_empty());
        assert!(exported_names(b"not an image").is_none());
    }

    #[test]
    fn something_that_is_not_an_image_has_no_imports() {
        assert!(imported_libraries(b"not a library").is_none());
        let (absent, stale) = diagnose(b"not a library", |_| Provided::Absent);
        assert!(absent.is_empty() && stale.is_empty());
    }

    #[test]
    fn a_symbol_names_its_crate() {
        assert_eq!(crate_of(APPLY).as_deref(), Some("pulsar_reflection"));
        // Legacy mangling: `<alloc::vec::Vec<scene::Row> as core::ops::drop::Drop>::drop`.
        assert_eq!(
            crate_of("_ZN75_$LT$alloc..vec..Vec$LT$scene..Row$GT$$u20$as$u20$core..ops..drop..Drop$GT$4drop17h0123456789abcdefE").as_deref(),
            Some("scene")
        );
        assert_eq!(
            crate_of("_ZN4core3fmt5write17h0123456789abcdefE").as_deref(),
            Some("core")
        );
        assert_eq!(crate_of("sqlite3_open"), None);
    }

    #[test]
    fn missing_symbols_name_the_library_and_their_crates() {
        let game = fake_pe(
            &[],
            &[
                ("reflection_dylib.dll", &["kept", APPLY]),
                ("gone_dylib.dll", &["x"]),
                ("kernel32.dll", &["Sleep"]),
                ("locked.dll", &["y"]),
            ],
        );
        let (absent, stale) = diagnose(&game, |name| match name {
            "reflection_dylib.dll" => Provided::File(fake_pe(&["kept"], &[])),
            "kernel32.dll" => Provided::System,
            "locked.dll" => Provided::Unread,
            _ => Provided::Absent,
        });
        assert_eq!(absent, ["gone_dylib.dll"]);
        assert_eq!(
            stale,
            [MissingSymbols {
                library: "reflection_dylib.dll".into(),
                total: 1,
                first: vec![APPLY.into()],
                crates: vec!["pulsar_reflection".into()],
            }]
        );
    }
}
