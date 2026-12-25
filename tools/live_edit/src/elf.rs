//! Linking for Linux.

use std::collections::{BTreeMap, HashMap};

use anyhow::{Context as _, Result, bail};
use object::{Object as _, ObjectSection as _, Relocation, elf};

use crate::image::Image;
use crate::library::{Library, Place, Section, Target};
use crate::link::{Found, Linker};
use crate::machine;

/// Whether an image names everything it has.
pub const NAMES_ALL: bool = true;

/// What a name stands for that the linker gives a meaning.
pub fn made_by_linker(_: &mut Linker<'_>, name: &str) -> Result<Option<u64>> {
    // Only something to measure from.
    Ok((name == "_GLOBAL_OFFSET_TABLE_").then_some(0))
}

/// Find out where the things of `library` are that only its own objects know. The
/// file has a list of everything.
pub fn learn(_: &mut Image, _: &Library<'_>) -> Result<()> {
    Ok(())
}

/// Whether a section is a part of the unwind table, which is not placed as one.
pub fn describes_code(_: &object::Section<'_, '_>) -> bool {
    false
}

/// Fill in one reference, at `at`.
pub fn fill(
    linker: &mut Linker<'_>,
    at: u64,
    size: usize,
    relocation: &Relocation,
    target: Found,
) -> Result<()> {
    let addend = relocation.addend();
    let kind = machine::kind(relocation);
    let from = |address: u64| address as i64 + addend - at as i64;
    let target = match target {
        Found::At(address) => address,
        Found::ThreadLocal { image, distance } => {
            if image == 0 {
                bail!("the program's thread locals are at an unknown place");
            }
            // The code asks the loader, with the number of the image and the
            // distance in it.
            let distance = match kind {
                elf::R_X86_64_TLSGD => distance,
                elf::R_X86_64_TLSLD => 0,
                elf::R_X86_64_DTPOFF32 => {
                    return linker.write(at, size, distance as i64 + addend);
                }
                _ => bail!("a thread local is used in a way that is not known ({kind})"),
            };
            linker.align(16);
            let pair = linker.end();
            linker.bytes.extend_from_slice(&image.to_le_bytes());
            linker.bytes.extend_from_slice(&distance.to_le_bytes());
            return linker.write(at, size, from(pair));
        }
    };
    let value = match kind {
        elf::R_X86_64_64 => target as i64 + addend,
        elf::R_X86_64_PC64 => from(target),
        elf::R_X86_64_PC32 => from(target),
        elf::R_X86_64_PLT32 if i32::try_from(from(target)).is_err() => from(linker.bridge(target)),
        elf::R_X86_64_PLT32 => from(target),
        elf::R_X86_64_GOTPCREL | elf::R_X86_64_GOTPCRELX | elf::R_X86_64_REX_GOTPCRELX => {
            from(linker.slot(target))
        }
        elf::R_X86_64_TLSLD => {
            // Names no thread local, only the image.
            let image = linker.home.thread_locals;
            return fill(
                linker,
                at,
                size,
                relocation,
                Found::ThreadLocal { image, distance: 0 },
            );
        }
        _ => bail!("a reference of a kind that is not known ({kind})"),
    };
    linker.write(at, size, value)
}

/// A function's entry in the unwind table names two sections: its code, and what
/// says where its cleanup code is. Bring the second in with the first.
pub fn before(linker: &mut Linker<'_>, section: Section) -> Result<()> {
    if !linker.cleanups.contains_key(&section.object) {
        let cleanups = cleanups(linker, section.object)?;
        linker.cleanups.insert(section.object, cleanups);
    }
    let cleanups = linker.cleanups[&section.object].get(&section.index);
    for section in cleanups.cloned().unwrap_or_default() {
        let offset = 0;
        linker.place(Place { section, offset })?;
    }
    Ok(())
}

/// For the code sections of an object, the sections that say where the cleanup
/// code is: one for each function.
fn cleanups(linker: &Linker<'_>, object: usize) -> Result<HashMap<usize, Vec<Section>>> {
    let mut found: HashMap<usize, Vec<Section>> = HashMap::new();
    for table in linker.new.objects[object].sections().filter(is_table) {
        let relocations: BTreeMap<u64, Relocation> = table.relocations().collect();
        for entry in entries(table.data()?)?
            .iter()
            .filter(|entry| !entry.is_shared)
        {
            let mut named = relocations
                .range(entry.start as u64..entry.end as u64)
                .filter_map(|(_, relocation)| linker.section_of(object, relocation.target()));
            if let (Some(code), Some(cleanup)) = (named.next(), named.next()) {
                found.entry(code.index).or_default().push(cleanup);
            }
        }
    }
    Ok(found)
}

fn is_table(section: &object::Section<'_, '_>) -> bool {
    section.name() == Ok(".eh_frame")
}

/// One entry of an unwind table.
struct Entry {
    start: usize,
    end: usize,
    /// What other entries begin with.
    is_shared: bool,
}

fn entries(table: &[u8]) -> Result<Vec<Entry>> {
    let mut entries = Vec::new();
    let mut at = 0;
    while let Some(head) = table.get(at..at + 8) {
        let size = u32::from_le_bytes(head[..4].try_into()?);
        if size == 0 {
            break;
        }
        let end = at + 4 + size as usize;
        entries.push(Entry {
            start: at,
            end,
            is_shared: head[4..] == [0; 4],
        });
        at = end;
    }
    Ok(entries)
}

/// Add the unwind table for the functions in the patch.
pub fn unwind(linker: &mut Linker<'_>) -> Result<(u64, u32)> {
    linker.align(8);
    let start = linker.end();
    let mut count = 0;
    let mut objects: Vec<usize> = linker.placed.keys().map(|section| section.object).collect();
    objects.sort_unstable();
    objects.dedup();
    for object in objects {
        let file = &linker.new.objects[object];
        for table in file.sections().filter(is_table) {
            let bytes = table.data()?;
            let from = Section {
                object,
                index: table.index().0,
            };
            let relocations: BTreeMap<u64, Relocation> = table.relocations().collect();
            // Where the shared beginnings went.
            let mut shared: HashMap<usize, u64> = HashMap::new();
            for entry in entries(bytes)?.iter().filter(|entry| !entry.is_shared) {
                let code = relocations
                    .get(&(entry.start as u64 + 8))
                    .and_then(|relocation| linker.section_of(object, relocation.target()));
                if !code.is_some_and(|code| linker.placed.contains_key(&code)) {
                    continue;
                }
                let head = &bytes[entry.start + 4..entry.start + 8];
                let back = u32::from_le_bytes(head.try_into()?) as usize;
                let beginning = entry.start + 4 - back;
                let copy = |linker: &mut Linker<'_>, start: usize| -> Result<u64> {
                    let size = u32::from_le_bytes(bytes[start..start + 4].try_into()?) as usize;
                    copy_entry(linker, from, bytes, &relocations, start..start + 4 + size)
                };
                let beginning = match shared.get(&beginning) {
                    Some(address) => *address,
                    None => {
                        let address = copy(linker, beginning)?;
                        shared.insert(beginning, address);
                        address
                    }
                };
                let at = copy(linker, entry.start)?;
                linker.write(at + 4, 4, (at + 4 - beginning) as i64)?;
                count += 1;
            }
        }
    }
    // The end of the table.
    linker.bytes.extend_from_slice(&[0; 4]);
    Ok((start, count))
}

fn copy_entry(
    linker: &mut Linker<'_>,
    from: Section,
    table: &[u8],
    relocations: &BTreeMap<u64, Relocation>,
    entry: std::ops::Range<usize>,
) -> Result<u64> {
    let address = linker.end();
    linker.bytes.extend_from_slice(&table[entry.clone()]);
    for (offset, relocation) in relocations.range(entry.start as u64..entry.end as u64) {
        let at = address + offset - entry.start as u64;
        let target = match linker.new.target(from, relocation)? {
            Some(Target::Nameless(place)) => {
                let placed = linker.placed.get(&place.section);
                let placed = placed.with_context(|| {
                    let what = linker.describe(place.section);
                    format!("an unwind entry names what is not there: {what}")
                })?;
                placed + place.offset
            }
            Some(Target::Named(name)) => {
                let own = linker.new.definition(from.object, relocation)?;
                let placed =
                    own.and_then(|place| Some(linker.placed.get(&place.section)? + place.offset));
                match placed {
                    Some(address) => address,
                    None => match linker.find(name)? {
                        Found::At(address) => address,
                        Found::ThreadLocal { .. } => bail!("an unwind entry names a thread local"),
                    },
                }
            }
            None => continue,
        };
        let size = machine::field(relocation, *offset)?.len();
        fill(linker, at, size, relocation, Found::At(target))?;
    }
    Ok(address)
}
