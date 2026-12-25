//! Linking for Windows.

use std::collections::HashSet;

use anyhow::{Result, bail};
use object::read::pe::PeFile64;
use object::{LittleEndian, Object as _, ObjectSection as _, Relocation, SectionKind, pe};

use crate::image::{Image, Thing, What};
use crate::library::{Library, Place, Section, Target};
use crate::link::{Found, Linker};
use crate::machine;

/// Whether an image names everything it has.
pub const NAMES_ALL: bool = false;

/// What a name stands for that the linker gives a meaning.
pub fn made_by_linker(linker: &mut Linker<'_>, name: &str) -> Result<Option<u64>> {
    if name == "__ImageBase" {
        return Ok(Some(linker.home.start));
    }
    // The place where the address of another library's function is.
    let Some(function) = name.strip_prefix("__imp_") else {
        return Ok(None);
    };
    if linker.home.get(name).is_some() {
        return Ok(None);
    }
    match linker.find(function)? {
        Found::At(address) => Ok(Some(linker.slot(address))),
        Found::ThreadLocal { .. } => bail!("another library's thread local `{function}`"),
    }
}

/// Whether a section is a part of the unwind table.
pub fn describes_code(section: &object::Section<'_, '_>) -> bool {
    section
        .name()
        .is_ok_and(|name| name.starts_with(".pdata") || name.starts_with(".xdata"))
}

/// Fill in one reference, at `at`.
pub fn fill(
    linker: &mut Linker<'_>,
    at: u64,
    size: usize,
    relocation: &Relocation,
    target: Found,
) -> Result<()> {
    let start = usize::try_from(at - linker.address)?;
    let addend = machine::addend(relocation, &linker.bytes[start..start + size]);
    let kind = u16::try_from(machine::kind(relocation))?;
    let target = match (target, kind) {
        // The code finds the thread's values itself, and wants the distance.
        (Found::ThreadLocal { image, distance }, pe::IMAGE_REL_AMD64_SECREL) => {
            if image != linker.home.thread_locals {
                bail!("a thread local of another library");
            }
            return linker.write(at, size, distance as i64 + addend);
        }
        (Found::ThreadLocal { .. }, _) => {
            bail!("a thread local is used in a way that is not known ({kind})")
        }
        (Found::At(address), _) => address,
    };
    let value = match kind {
        pe::IMAGE_REL_AMD64_ADDR64 => target as i64 + addend,
        pe::IMAGE_REL_AMD64_ADDR32NB => {
            let from_home = |target: u64| target as i64 + addend - linker.home.start as i64;
            // The program's own numbers count up from where it begins.
            if u32::try_from(from_home(target)).is_ok() {
                from_home(target)
            } else {
                let start = linker.home.start as i64;
                linker.bridge(target) as i64 + addend - start
            }
        }
        pe::IMAGE_REL_AMD64_REL32..=pe::IMAGE_REL_AMD64_REL32_5 => {
            // From the end of the instruction, which can go on behind the field.
            let behind = i64::from(kind - pe::IMAGE_REL_AMD64_REL32);
            let from = at as i64 + 4 + behind;
            let distance = target as i64 + addend - from;
            let is_call = start > 0 && matches!(linker.bytes[start - 1], 0xe8 | 0xe9);
            match i32::try_from(distance) {
                Ok(distance) => distance.into(),
                Err(_) if is_call => linker.bridge(target) as i64 + addend - from,
                Err(_) => bail!("the program is too far from the patch"),
            }
        }
        _ => bail!("a reference of a kind that is not known ({kind})"),
    };
    linker.write(at, size, value)
}

/// A function's entry in the unwind table is a section of its own, which nothing
/// refers to. Bring it in with the function.
pub fn before(linker: &mut Linker<'_>, section: Section) -> Result<()> {
    if !linker.cleanups.contains_key(&section.object) {
        let object = section.object;
        let mut entries = std::collections::HashMap::new();
        for table in tables(linker.new, object) {
            for (_, relocation) in table.relocations().take(1) {
                if let Some(code) = linker.section_of(object, relocation.target()) {
                    let index = table.index().0;
                    let entry = Section { object, index };
                    entries
                        .entry(code.index)
                        .or_insert_with(Vec::new)
                        .push(entry);
                }
            }
        }
        linker.cleanups.insert(object, entries);
    }
    let entries = linker.cleanups[&section.object].get(&section.index);
    for section in entries.cloned().unwrap_or_default() {
        linker.place(Place { section, offset: 0 })?;
    }
    Ok(())
}

fn tables<'a, 'b>(
    library: &'b Library<'a>,
    object: usize,
) -> impl Iterator<Item = object::Section<'a, 'b>> {
    let sections = library.objects[object].sections();
    sections.filter(|section| section.name() == Ok(".pdata"))
}

/// Add the unwind table for the functions in the patch: their entries, by address.
pub fn unwind(linker: &mut Linker<'_>) -> Result<(u64, u32)> {
    const ENTRY: usize = 12;
    let mut entries: Vec<[u8; ENTRY]> = Vec::new();
    for (section, address) in &linker.placed {
        let section = linker.new.section(*section)?;
        if section.name() == Ok(".pdata") {
            let start = usize::try_from(address - linker.address)?;
            let end = start + usize::try_from(section.size())?;
            let (table, _) = linker.bytes[start..end].as_chunks::<ENTRY>();
            entries.extend(table);
        }
    }
    entries.sort_unstable_by_key(|entry| u32::from_le_bytes(entry[..4].try_into().unwrap()));
    linker.align(16);
    let start = linker.end();
    linker.bytes.extend(entries.iter().flatten());
    Ok((start, u32::try_from(entries.len())?))
}

/// A program or library as the linker wrote it.
#[derive(Debug)]
pub struct Linked {
    pub bytes: memmap2::Mmap,
    /// Where it would like to be in memory, which its own addresses go by.
    prefers: u64,
    /// The distance from its beginning in memory, the place in the file, the size.
    sections: Vec<(u64, u64, u64)>,
    /// Where the first value of the thread locals is, and their size.
    thread_locals: Option<(u64, u64)>,
}

impl Linked {
    pub fn new(bytes: memmap2::Mmap) -> Result<Self> {
        let file = object::File::parse(&*bytes)?;
        let prefers = file.relative_address_base();
        let sections = file.sections().filter_map(|section| {
            let (at, size) = section.file_range()?;
            Some((section.address() - prefers, at, size))
        });
        let sections = sections.collect();
        let thread_locals = thread_locals(&bytes)?;
        drop(file);
        Ok(Self {
            bytes,
            prefers,
            sections,
            thread_locals,
        })
    }

    /// What a name at `distance` from the beginning is of.
    pub fn thing(&self, start: u64, distance: u64, is_function: bool) -> Thing {
        if let Some((first, size)) = self.thread_locals
            && (first..first + size).contains(&distance)
        {
            let (address, what) = (distance - first, What::ThreadLocal);
            return Thing {
                address,
                size: 0,
                what,
            };
        }
        let what = if is_function {
            What::Function
        } else {
            What::Data
        };
        let distance = if is_function {
            self.behind_jump(distance)
        } else {
            distance
        };
        Thing {
            address: start + distance,
            size: 0,
            what,
        }
    }

    fn at(&self, distance: u64, size: usize) -> Option<&[u8]> {
        let (start, at, _) = self
            .sections
            .iter()
            .find(|(start, _, have)| (*start..start + have).contains(&distance))?;
        let from = usize::try_from(at + distance - start).ok()?;
        self.bytes.get(from..from + size)
    }

    /// A linker that expects to be run again has every call go through a table of
    /// jumps, one behind the other. Where such a jump leads.
    fn behind_jump(&self, distance: u64) -> u64 {
        let is_jump = |at: u64| self.at(at, 1) == Some(&[0xe9]);
        let is_table = is_jump(distance)
            && (is_jump(distance + 5) || distance.checked_sub(5).is_some_and(is_jump));
        match self.at(distance + 1, 4) {
            Some(to) if is_table => {
                let to = i32::from_le_bytes(to.try_into().unwrap());
                (distance + 5).wrapping_add_signed(to.into())
            }
            _ => distance,
        }
    }
}

/// Where the first values of a file's thread locals are, and their size.
fn thread_locals(bytes: &[u8]) -> Result<Option<(u64, u64)>> {
    let file = PeFile64::parse(bytes)?;
    let Some(table) = file.data_directory(pe::IMAGE_DIRECTORY_ENTRY_TLS) else {
        return Ok(None);
    };
    let table = table.data(bytes, &file.section_table())?;
    let Ok((table, _)) = object::pod::from_bytes::<pe::ImageTlsDirectory64>(table) else {
        bail!("a table of thread locals that is cut off");
    };
    let start = table.start_address_of_raw_data.get(LittleEndian);
    let end = table.end_address_of_raw_data.get(LittleEndian);
    let start = start - file.relative_address_base();
    Ok(Some((start, end - file.relative_address_base() - start)))
}

/// Find out where the things of `library` are that only its own objects know: they
/// are in no list. The linked code says it: every reference of a function at a
/// known place was filled in by the linker.
pub fn learn(image: &mut Image, library: &Library<'_>) -> Result<()> {
    let names = library.functions.keys().chain(library.data.keys());
    let mut open: Vec<Seen> = names
        .filter_map(|name| Seen::named(image, library, name))
        .collect();
    let mut seen = HashSet::new();
    while let Some(section) = open.pop() {
        if !seen.insert(section.section) {
            continue;
        }
        for reference in references(image, library, section)? {
            match reference {
                Reference::Named(name, thing, of) => {
                    image.add(name, thing);
                    open.extend(of);
                }
                Reference::Nameless(section) => open.push(section),
            }
        }
    }
    Ok(())
}

/// A section of a library, and how far from the image's beginning it is there.
struct Seen {
    section: Section,
    distance: u64,
}

impl Seen {
    fn named(image: &Image, library: &Library<'_>, name: &str) -> Option<Self> {
        Self::at(image, library.place(name)?, image.get(name)?)
    }

    /// The section of `place`, when that is `thing`.
    fn at(image: &Image, place: Place, thing: Thing) -> Option<Self> {
        let distance = thing.address.checked_sub(image.start)?;
        (thing.what != What::ThreadLocal).then_some(Self {
            section: place.section,
            distance: distance.checked_sub(place.offset)?,
        })
    }
}

enum Reference<'a> {
    /// With its section: units can have a copy each of one name.
    Named(&'a str, Thing, Option<Seen>),
    Nameless(Seen),
}

/// What the image has at the places a section refers to. Nothing when it has other
/// code there.
fn references<'a>(
    image: &mut Image,
    library: &Library<'a>,
    seen: Seen,
) -> Result<Vec<Reference<'a>>> {
    let (section, start) = (library.section(seen.section)?, seen.distance);
    let Some(linked) = &image.linked else {
        return Ok(Vec::new());
    };
    let mut written = section.data()?.to_vec();
    let Some(now) = linked.at(start, written.len()) else {
        return Ok(Vec::new());
    };
    let mut now = now.to_vec();
    let mut found = Vec::new();
    for (offset, relocation) in section.relocations() {
        let field = machine::field(&relocation, offset)?;
        let before = machine::addend(&relocation, &written[field.clone()]);
        let value = machine::addend(&relocation, &now[field.clone()]).wrapping_sub(before);
        written[field.clone()].fill(0);
        now[field].fill(0);
        let Some(target) = library.target(seen.section, &relocation)? else {
            continue;
        };
        let distance = match u16::try_from(machine::kind(&relocation))? {
            pe::IMAGE_REL_AMD64_SECREL => {
                if let Target::Named(name) = target {
                    let (address, what) = (u64::from(value as u32), What::ThreadLocal);
                    let size = 0;
                    let thing = Thing {
                        address,
                        size,
                        what,
                    };
                    found.push(Reference::Named(name, thing, None));
                }
                continue;
            }
            kind @ pe::IMAGE_REL_AMD64_REL32..=pe::IMAGE_REL_AMD64_REL32_5 => {
                let behind = 4 + u64::from(kind - pe::IMAGE_REL_AMD64_REL32);
                (start + offset + behind).wrapping_add_signed(value)
            }
            pe::IMAGE_REL_AMD64_ADDR32NB => u64::from(value as u32),
            pe::IMAGE_REL_AMD64_ADDR64 => (value as u64).wrapping_sub(linked.prefers),
            _ => continue,
        };
        if distance >= image.end - image.start {
            continue;
        }
        match target {
            // Another library's name is for a jump to it, or for where its address is.
            Target::Named(name) => {
                let very_one = library.definition(seen.section.object, &relocation)?;
                if let Some(place) = very_one.or_else(|| library.place(name)) {
                    let is_function = library.functions.contains_key(name);
                    let thing = linked.thing(image.start, distance, is_function);
                    let of = Seen::at(image, place, thing);
                    found.push(Reference::Named(name, thing, of));
                }
            }
            Target::Nameless(place) => {
                let is_code = library.section(place.section)?.kind() == SectionKind::Text;
                if let (false, Some(distance)) = (is_code, distance.checked_sub(place.offset)) {
                    let section = place.section;
                    found.push(Reference::Nameless(Seen { section, distance }));
                }
            }
        }
    }
    if written != now {
        return Ok(Vec::new());
    }
    if section.kind() == SectionKind::Text
        && let Some(name) = library.beginnings.get(&seen.section)
    {
        image.has_size(name, section.size());
    }
    Ok(found)
}
