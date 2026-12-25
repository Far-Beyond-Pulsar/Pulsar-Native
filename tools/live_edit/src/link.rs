//! Making a patch: the new code, placed in memory near the program and tied to
//! it.
//!
//! Every function and constant is a section of its own in an object file. The
//! ones a plan names are laid out one after the other, with what they need that
//! the program does not have, and every reference is filled in with an address of
//! the running program or of the patch.

use std::collections::{HashMap, VecDeque};

use anyhow::{Context as _, Result, bail};
use object::{Object as _, ObjectSection as _, ObjectSymbol as _, Relocation, SectionKind};

use crate::image::{Image, Thing, What};
use crate::library::{Library, Place, Section, Target};
use crate::plan::{Plan, readable};

#[cfg(windows)]
pub(crate) use crate::coff as system;
#[cfg(target_os = "linux")]
pub(crate) use crate::elf as system;
use crate::machine;

/// Code to bring into the running program.
#[derive(Debug)]
pub struct Patch {
    pub address: u64,
    /// Where the image it is for begins.
    #[cfg_attr(
        not(windows),
        expect(dead_code, reason = "Linux goes by addresses alone")
    )]
    pub home: u64,
    pub bytes: Vec<u8>,
    /// Where the tables begin that a panic finds its way with, and how many
    /// entries they have, where the system wants to know.
    pub unwind: (u64, u32),
    /// The start of a function in the program, and its new version.
    pub redirects: Vec<(u64, u64)>,
    /// What the patch has in place of the program's.
    pub replaced: Vec<(String, Thing)>,
    /// As well, but only code of this patch can call it.
    pub agreed: Vec<String>,
    /// What the patch has that the program did not.
    pub new: Vec<(String, Thing)>,
}

/// The program lacks something that code of the patch uses: nothing in it did, so
/// the linker left it out. The crate that has it can be
/// [added](Library::supply).
#[derive(Clone, Debug)]
pub struct Missing(pub String);

impl std::error::Error for Missing {}

impl std::fmt::Display for Missing {
    fn fmt(&self, to: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            to,
            "the running program does not have `{}`",
            readable(&self.0)
        )
    }
}

/// A jump of five bytes goes over the start of a redirected function.
pub const JUMP: usize = 5;

pub struct Linker<'a> {
    pub new: &'a Library<'a>,
    pub plan: &'a Plan,
    /// The image the patch is for.
    pub home: &'a Image,
    /// All images of the program.
    pub images: &'a [Image],
    pub address: u64,
    pub bytes: Vec<u8>,
    pub placed: HashMap<Section, u64>,
    open: VecDeque<Section>,
    /// Addresses the code reads its way from.
    slots: HashMap<u64, u64>,
    /// What the format's reader found out about an object's functions.
    pub cleanups: HashMap<usize, HashMap<usize, Vec<Section>>>,
}

/// What a name comes to.
pub enum Found {
    At(u64),
    /// A thread local: the image it is in, and its distance from the first.
    ThreadLocal {
        image: u64,
        distance: u64,
    },
}

impl<'a> Linker<'a> {
    /// The patch for `home` that has what `plan` says, to be put at `address`.
    pub fn link(
        new: &'a Library<'a>,
        plan: &'a Plan,
        home: &'a Image,
        images: &'a [Image],
        address: u64,
    ) -> Result<Patch> {
        let mut linker = Self {
            new,
            plan,
            home,
            images,
            address,
            bytes: Vec::new(),
            placed: HashMap::new(),
            open: VecDeque::new(),
            slots: HashMap::new(),
            cleanups: HashMap::new(),
        };
        let mut redirects = Vec::new();
        for name in &plan.redirected {
            let place = new.place(name).context("a redirected function is gone")?;
            let to = linker.place(place)?;
            for entry in home.entries(name) {
                // The next function begins at a multiple of 16.
                if entry.size != 0 && entry.size.next_multiple_of(16) < JUMP as u64 {
                    bail!("`{}` is too short to redirect", readable(name));
                }
                redirects.push((entry.address, to));
            }
        }
        let mut replaced = Vec::new();
        let (agreed, others): (Vec<&String>, Vec<&String>) = plan
            .replaced
            .iter()
            .partition(|name| new.agreed.contains(name.as_str()));
        for name in others {
            let place = new.place(name).context("a replaced function is gone")?;
            let thing = Thing {
                address: linker.place(place)?,
                size: new.section(place.section)?.size(),
                what: if new.functions.contains_key(name.as_str()) {
                    What::Function
                } else {
                    What::Data
                },
            };
            replaced.push((name.clone(), thing));
        }
        while let Some(section) = linker.open.pop_front() {
            linker.fill(section)?;
        }
        let unwind = system::unwind(&mut linker)?;
        Ok(Patch {
            address,
            home: home.start,
            unwind,
            redirects,
            replaced,
            agreed: agreed.into_iter().cloned().collect(),
            new: linker.brought()?,
            bytes: linker.bytes,
        })
    }

    /// Everything with a name in the patch that the program did not have.
    fn brought(&self) -> Result<Vec<(String, Thing)>> {
        let own = self
            .new
            .functions
            .iter()
            .map(|(name, places)| (name, &places[0]));
        let all = own.chain(&self.new.data).chain(&self.new.supplied);
        let mut brought = Vec::new();
        for (name, place) in all {
            let Some(address) = self.placed.get(&place.section) else {
                continue;
            };
            if self.plan.replaced.contains(*name)
                || self.new.agreed.contains(name)
                || self.home.get(name).is_some()
            {
                continue;
            }
            let section = self.new.section(place.section)?;
            let is_code = section.kind() == SectionKind::Text;
            let thing = Thing {
                address: address + place.offset,
                size: section.size() - place.offset,
                what: if is_code { What::Function } else { What::Data },
            };
            brought.push(((*name).to_owned(), thing));
        }
        Ok(brought)
    }

    pub fn align(&mut self, to: usize) {
        // An instruction that stops the program, should it ever get there.
        self.bytes
            .resize(self.bytes.len().next_multiple_of(to), 0xcc);
    }

    /// The address of the next byte.
    pub fn end(&self) -> u64 {
        self.address + self.bytes.len() as u64
    }

    /// Where a place of the library is in the patch, which it is put in.
    pub fn place(&mut self, place: Place) -> Result<u64> {
        if let Some(address) = self.placed.get(&place.section) {
            return Ok(address + place.offset);
        }
        let section = self.new.section(place.section)?;
        self.align(usize::try_from(section.align().max(16))?);
        let address = self.end();
        let bytes = section.data()?;
        self.bytes.extend_from_slice(bytes);
        // Zeroes are not in the file.
        let rest = usize::try_from(section.size())?.saturating_sub(bytes.len());
        self.bytes.resize(self.bytes.len() + rest, 0);
        self.placed.insert(place.section, address);
        self.open.push_back(place.section);
        Ok(address + place.offset)
    }

    /// Where the patch has `name` of its own, whatever the program calls so: a
    /// label inside a function that is in the patch, a function as the unwind table
    /// in `from` describes it, or one that only code compiled with it can call.
    fn own(&mut self, from: Section, relocation: &Relocation, name: &str) -> Result<Option<u64>> {
        let Some(place) = self.new.definition(from.object, relocation)? else {
            return Ok(None);
        };
        let is_label = place.offset != 0 && self.placed.contains_key(&place.section);
        if is_label
            || self.new.agreed.contains(name)
            || system::describes_code(&self.new.section(from)?)
        {
            return self.place(place).map(Some);
        }
        Ok(None)
    }

    /// What code of the patch has to use for `name`.
    pub fn find(&mut self, name: &str) -> Result<Found> {
        if let Some(address) = system::made_by_linker(self, name)? {
            return Ok(Found::At(address));
        }
        let place = self.new.place(name);
        if !self.plan.replaced.contains(name) {
            let elsewhere = || {
                self.images
                    .iter()
                    .find_map(|image| Some((image, image.get(name)?)))
            };
            let own = self.home.get(name).map(|thing| (self.home, thing));
            let own = own.filter(|_| !self.home.agreed.contains(name) || place.is_none());
            // What the crate defines and this image lacks is taken from it, not
            // from another image that has a copy.
            let known = match own {
                None if place.is_some() => None,
                own => own.or_else(elsewhere),
            };
            if let Some((image, thing)) = known {
                return Ok(match thing.what {
                    What::ThreadLocal => Found::ThreadLocal {
                        image: image.thread_locals,
                        distance: thing.address,
                    },
                    _ => Found::At(thing.address),
                });
            }
        }
        if self.new.thread_locals.contains(name) {
            bail!("`{}` is a new thread local", readable(name));
        }
        if self.plan.lost.contains(name) {
            bail!("the program's `{}` was not found", readable(name));
        }
        let place = place.or_else(|| self.new.supplied.get(name).copied());
        let Some(place) = place else {
            let has = |name: &str| self.images.iter().any(|image| image.get(name).is_some());
            if let Some(function) = allocator(name, has) {
                return self.find(&function);
            }
            return Err(Missing(name.to_owned()).into());
        };
        Ok(Found::At(self.place(place)?))
    }

    /// Put `address` in the patch, for code that reads where to go.
    pub fn slot(&mut self, address: u64) -> u64 {
        if let Some(slot) = self.slots.get(&address) {
            return *slot;
        }
        self.align(8);
        let slot = self.end();
        self.bytes.extend_from_slice(&address.to_le_bytes());
        self.slots.insert(address, slot);
        slot
    }

    /// Put a jump to `address` in the patch, for what cannot reach that far. It
    /// keeps every register.
    pub fn bridge(&mut self, address: u64) -> u64 {
        self.align(16);
        let bridge = self.end();
        self.bytes.extend_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
        self.bytes.extend_from_slice(&address.to_le_bytes());
        bridge
    }

    /// Write `value` at `address` of the patch, in as many bytes as `size`.
    pub fn write(&mut self, address: u64, size: usize, value: i64) -> Result<()> {
        let at = usize::try_from(address - self.address)?;
        if size == 4 && i32::try_from(value).is_err() && u32::try_from(value).is_err() {
            bail!("the program is too far from the patch");
        }
        self.bytes[at..at + size].copy_from_slice(&value.to_le_bytes()[..size]);
        Ok(())
    }

    /// Fill in the references of a section that is in the patch.
    fn fill(&mut self, section: Section) -> Result<()> {
        let base = self.placed[&section];
        system::before(self, section)?;
        let relocations: Vec<_> = self.new.section(section)?.relocations().collect();
        for (offset, relocation) in relocations {
            let target = match self.new.target(section, &relocation)? {
                Some(Target::Nameless(place)) => Found::At(self.place(place)?),
                Some(Target::Named(name)) => match self.own(section, &relocation, name)? {
                    Some(address) => Found::At(address),
                    None => self.find(name)?,
                },
                None => continue,
            };
            let field = machine::field(&relocation, offset)?;
            system::fill(self, base + offset, field.len(), &relocation, target)
                .with_context(|| self.describe(section))?;
        }
        Ok(())
    }

    /// What a section is of, in words.
    pub fn describe(&self, section: Section) -> String {
        let named =
            self.new.objects[section.object].section_by_index(object::SectionIndex(section.index));
        let name = named
            .ok()
            .and_then(|section| section.name().ok().map(str::to_owned));
        let name = name.unwrap_or_default();
        readable(name.strip_prefix(".text.").unwrap_or(&name))
    }

    /// The section a relocation's symbol is in.
    pub fn section_of(&self, object: usize, target: object::RelocationTarget) -> Option<Section> {
        let object::RelocationTarget::Symbol(index) = target else {
            return None;
        };
        let symbol = self.new.symbol(object, index).ok()?;
        Some(Section {
            object,
            index: symbol.section_index()?.0,
        })
    }
}

/// The function behind one of the allocator's that every crate calls. The compiler
/// writes those when it links a program, so no crate has the ones this program did
/// not use. `has` says whether the program has a function.
fn allocator(name: &str, has: impl Fn(&str) -> bool) -> Option<String> {
    let (before, function) = name.split_once("___rust_")?;
    // The length of the function's name.
    let before = before.trim_end_matches(|digit: char| digit.is_ascii_digit());
    if !before.ends_with("7___rustc") {
        return None;
    }
    let named = |by: &str, function: &str| {
        let function = format!("__{by}_{function}");
        format!("{before}{}_{function}", function.len())
    };
    // A program with an allocator of its own has this one.
    let by = if has(&named("rg", "dealloc")) {
        "rg"
    } else {
        "rdl"
    };
    Some(named(by, function))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_allocator_a_program_has_is_behind_what_crates_call() {
        let called = "_RNvCs5fGHjzWXRav_7___rustc19___rust_alloc_zeroed";
        assert_eq!(
            allocator(called, |_| false).unwrap(),
            "_RNvCs5fGHjzWXRav_7___rustc18___rdl_alloc_zeroed"
        );
        assert_eq!(
            allocator(called, |name| name.ends_with("12___rg_dealloc")).unwrap(),
            "_RNvCs5fGHjzWXRav_7___rustc17___rg_alloc_zeroed"
        );
        assert_eq!(allocator("_RNvCsaEFv_4door4open", |_| false), None);
    }
}
