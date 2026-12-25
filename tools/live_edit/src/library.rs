//! A compiled crate (`.rlib`), function by function.

use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};

use anyhow::{Context as _, Result};
use object::{
    Object as _, ObjectSection as _, ObjectSymbol as _, Relocation, RelocationTarget, SectionIndex,
    SectionKind, SymbolIndex, SymbolKind, SymbolSection,
};

use crate::machine;

pub type File<'a> = object::File<'a>;

/// A section: the object it is in, and its place there.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Section {
    pub object: usize,
    pub index: usize,
}

/// Where something begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Place {
    pub section: Section,
    pub offset: u64,
}

/// What a piece of code or data refers to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target<'a> {
    /// Something every object calls by this name.
    Named(&'a str),
    /// Something without a name: a constant, a table of functions.
    Nameless(Place),
}

/// The objects of a compiled crate.
#[derive(Debug)]
pub struct Library<'a> {
    pub objects: Vec<File<'a>>,
    /// Every function, by name. Units can have a copy each.
    pub functions: HashMap<&'a str, Vec<Place>>,
    /// What begins at a section's first byte, when it has a name.
    pub beginnings: HashMap<Section, &'a str>,
    /// Every other thing that has a name.
    pub data: HashMap<&'a str, Place>,
    pub thread_locals: HashSet<&'a str>,
    /// The names other crates can use.
    pub shared: HashSet<&'a str>,
    /// What crates it uses have, by name, once they were [added](Self::supply).
    pub supplied: HashMap<&'a str, Place>,
    /// What an optimised crate uses in other objects than the one it is of, by what
    /// the compiler calls it in this build.
    passed_on: HashMap<&'a str, Place>,
    /// What every other crate can use, by a name that is the same in every build.
    outer: HashSet<Section>,
    /// Those of them the optimiser may have given other arguments than they were
    /// written with, once they were [looked for](Self::look_for_agreed). It does so
    /// when it knows all callers, and each time it can decide otherwise.
    pub agreed: HashSet<&'a str>,
}

/// The compiler gives a private function another name when it lets other units
/// call it.
pub fn plain_name(name: &str) -> &str {
    name.split_once(".llvm.").map_or(name, |(name, _)| name)
}

/// Whether a name says nothing: it is another one in every build.
fn is_nameless(name: &str) -> bool {
    const MADE_UP: [&str; 8] = [
        ".L",
        "anon.",
        "vtable.",
        "alloc_",
        "switch.table",
        "str.",
        "GCC_except_table",
        "$",
    ];
    name.is_empty()
        || name.starts_with('.')
        || MADE_UP.iter().any(|made_up| name.starts_with(made_up))
}

impl<'a> Library<'a> {
    pub fn read(bytes: &'a [u8]) -> Result<Self> {
        let mut library = Self {
            objects: Vec::new(),
            functions: HashMap::new(),
            beginnings: HashMap::new(),
            data: HashMap::new(),
            thread_locals: HashSet::new(),
            shared: HashSet::new(),
            supplied: HashMap::new(),
            passed_on: HashMap::new(),
            outer: HashSet::new(),
            agreed: HashSet::new(),
        };
        for file in files(bytes)? {
            library.add(file)?;
        }
        Ok(library)
    }

    /// Add a crate this one uses, for code of it that the program does not have.
    pub fn supply(&mut self, bytes: &'a [u8]) -> Result<()> {
        for file in files(bytes)? {
            let object = self.objects.len();
            for symbol in file.symbols().filter(|symbol| symbol.is_definition()) {
                let (Some(index), name) = (symbol.section_index(), symbol_name(&symbol)) else {
                    continue;
                };
                let place = place(object, &file, index, &symbol)?;
                self.note(&symbol, place);
                if is_nameless(name) {
                    continue;
                }
                // One of its own can have the name of another crate's.
                if symbol.is_global() {
                    self.supplied.insert(name, place);
                } else {
                    self.supplied.entry(name).or_insert(place);
                }
                if place.offset == 0 {
                    self.beginnings.insert(place.section, name);
                }
                if machine::is_thread_local(&file.section_by_index(index)?) {
                    self.thread_locals.insert(name);
                }
            }
            self.objects.push(file);
        }
        Ok(())
    }

    fn add(&mut self, file: File<'a>) -> Result<()> {
        let object = self.objects.len();
        for symbol in file.symbols() {
            let SymbolSection::Section(index) = symbol.section() else {
                continue;
            };
            let name = symbol_name(&symbol);
            if matches!(symbol.kind(), SymbolKind::Section | SymbolKind::File) {
                continue;
            }
            let section = file.section_by_index(index)?;
            let place = place(object, &file, index, &symbol)?;
            self.note(&symbol, place);
            if is_nameless(name) {
                continue;
            }
            if symbol.is_global() {
                self.shared.insert(name);
            }
            // The program ran these when it began, and never does again.
            if section.name()?.starts_with(".text.startup") {
                continue;
            }
            // A label inside a function is not one.
            if section.kind() == SectionKind::Text && place.offset == 0 {
                let places = self.functions.entry(name).or_default();
                // First the one that other objects mean by the name.
                let at = if self.outer.contains(&place.section) {
                    0
                } else {
                    places.len()
                };
                places.insert(at, place);
            } else {
                self.data.entry(name).or_insert(place);
            }
            if place.offset == 0 {
                self.beginnings.insert(place.section, name);
            }
            if machine::is_thread_local(&section) {
                self.thread_locals.insert(name);
            }
        }
        self.objects.push(file);
        Ok(())
    }

    fn note(&mut self, symbol: &object::Symbol<'a, '_>, place: Place) {
        let name = symbol.name().unwrap_or("");
        if !symbol.is_global() {
            return;
        }
        if plain_name(name) != name || is_nameless(name) {
            self.passed_on.insert(name, place);
        } else if place.offset == 0 {
            self.outer.insert(place.section);
        }
    }

    /// Fill in [`agreed`](Self::agreed). One whose address is anywhere but in a
    /// call has callers the optimiser does not know, and is as it was written.
    pub fn look_for_agreed(&mut self) -> Result<()> {
        let objects: Vec<usize> = (0..self.objects.len()).collect();
        let known = in_parallel(&objects, |object| self.addresses(*object))?;
        let known: HashSet<Section> = known.into_iter().flatten().collect();
        let agreed = self.beginnings.iter().filter(|(section, _)| {
            !self.outer.contains(section)
                && !known.contains(section)
                && self
                    .section(**section)
                    .is_ok_and(|section| section.kind() == SectionKind::Text)
        });
        self.agreed = agreed.map(|(_, name)| *name).collect();
        Ok(())
    }

    /// The sections whose address an object has in its code or data.
    fn addresses(&self, object: usize) -> Result<Vec<Section>> {
        let mut found = Vec::new();
        for section in self.objects[object].sections() {
            let is_code = section.kind() == SectionKind::Text;
            if !is_code && !machine::is_data(&section) {
                continue;
            }
            let bytes = section.data()?;
            for (offset, relocation) in section.relocations() {
                let at = machine::field(&relocation, offset)?.start;
                if is_code && machine::is_branch(bytes, at) {
                    continue;
                }
                let place = self.definition(object, &relocation)?;
                found.extend(place.map(|place| place.section));
            }
        }
        Ok(found)
    }

    /// Where what a relocation of an object names is defined, when it is that very
    /// one: in the same object, or passed on by another.
    pub fn definition(&self, object: usize, relocation: &Relocation) -> Result<Option<Place>> {
        let RelocationTarget::Symbol(index) = relocation.target() else {
            return Ok(None);
        };
        let symbol = self.symbol(object, index)?;
        match symbol.section_index() {
            Some(index) => place(object, &self.objects[object], index, &symbol).map(Some),
            None => Ok(self.passed_on.get(symbol.name()?).copied()),
        }
    }

    /// Where `name` is defined.
    pub fn place(&self, name: &str) -> Option<Place> {
        let function = self.functions.get(name).map(|places| places[0]);
        function.or_else(|| self.data.get(name).copied())
    }

    pub fn section(&self, section: Section) -> Result<object::Section<'a, '_>> {
        Ok(self.objects[section.object].section_by_index(SectionIndex(section.index))?)
    }

    pub fn symbol(&self, object: usize, index: SymbolIndex) -> Result<object::Symbol<'a, '_>> {
        Ok(self.objects[object].symbol_by_index(index)?)
    }

    /// What a relocation in the section `from` refers to; `None` when it is to
    /// nothing.
    pub fn target(&self, from: Section, relocation: &Relocation) -> Result<Option<Target<'a>>> {
        let object = from.object;
        let RelocationTarget::Symbol(index) = relocation.target() else {
            return Ok(None);
        };
        let symbol = self.symbol(object, index)?;
        let name = symbol_name(&symbol);
        if symbol.kind() != SymbolKind::Section && !is_nameless(name) {
            return Ok(Some(Target::Named(name)));
        }
        let place = self.definition(object, relocation)?;
        let Place { section, offset } = place.with_context(|| format!("`{name}` is nowhere"))?;
        // The assembler names the section for what only this object uses.
        if let Some(name) = self.beginnings.get(&section)
            && offset == 0
            && (self.section(section)?.kind() != SectionKind::Text
                || machine::is_to_beginning(relocation, &self.section(from)?))
        {
            return Ok(Some(Target::Named(name)));
        }
        Ok(Some(Target::Nameless(Place { section, offset })))
    }

    /// Everything the function `name` refers to by name, also through data
    /// without one.
    fn references(&self, name: &str) -> Result<HashSet<&'a str>> {
        let mut found = HashSet::new();
        let mut seen = HashSet::new();
        let mut open: Vec<Section> = self.functions[name].iter().map(|at| at.section).collect();
        while let Some(section) = open.pop() {
            if !seen.insert(section) {
                continue;
            }
            for (_, relocation) in self.section(section)?.relocations() {
                match self.target(section, &relocation)? {
                    Some(Target::Named(name)) => {
                        found.insert(name);
                    }
                    // Constants that were put together: the whole of it says too
                    // much, and none of them refers to anything.
                    Some(Target::Nameless(place))
                        if !machine::is_merged(&self.section(place.section)?) =>
                    {
                        open.push(place.section);
                    }
                    Some(Target::Nameless(_)) | None => {}
                }
            }
        }
        Ok(found)
    }

    /// For everything with a name, the functions that refer to it.
    pub fn users(&self) -> Result<HashMap<&'a str, Vec<&'a str>>> {
        let names: Vec<&'a str> = self.functions.keys().copied().collect();
        let mut users: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        for part in in_parallel(&names, |name| Ok((*name, self.references(name)?)))? {
            let (user, used) = part;
            for used in used {
                users.entry(used).or_default().push(user);
            }
        }
        Ok(users)
    }

    /// A number for what every function does.
    pub fn fingerprints(&self) -> Result<HashMap<&'a str, Vec<u64>>> {
        let names: Vec<&'a str> = self.functions.keys().copied().collect();
        let prints = in_parallel(&names, |name| {
            let mut prints = Vec::new();
            for place in &self.functions[name] {
                prints.push(self.fingerprint(*place, &mut HashSet::new())?);
            }
            Ok((*name, prints))
        })?;
        Ok(prints.into_iter().collect())
    }

    /// A number for the contents at `place`. What it refers to counts by its
    /// name, or by its contents when it has none.
    pub fn fingerprint(&self, place: Place, open: &mut HashSet<Section>) -> Result<u64> {
        let section = self.section(place.section)?;
        let mut hash = DefaultHasher::new();
        if let Some(constant) = machine::merged(&section, place.offset)? {
            constant.hash(&mut hash);
            return Ok(hash.finish());
        }
        place.offset.hash(&mut hash);
        if !open.insert(place.section) {
            return Ok(hash.finish());
        }
        section.size().hash(&mut hash);
        let mut bytes = section.data()?.to_vec();
        let location = is_location(&section);
        if location {
            // The line and the column: they change with every line above.
            bytes[16..].fill(0);
        }
        for (offset, relocation) in section.relocations() {
            let field = machine::field(&relocation, offset)?;
            // Some formats keep what is added to the target here.
            let addend = machine::addend(&relocation, &bytes[field.clone()]);
            bytes[field].fill(0);
            let Some(target) = self.target(place.section, &relocation)? else {
                continue;
            };
            offset.hash(&mut hash);
            machine::kind(&relocation).hash(&mut hash);
            match target {
                Target::Named(name) => (name, addend).hash(&mut hash),
                Target::Nameless(mut place) => {
                    let to = self.section(place.section)?;
                    if to.kind() == SectionKind::Text {
                        // Inside a function: a jump, or its landing pad.
                        addend.hash(&mut hash);
                    } else if machine::is_merged(&to) {
                        // Which of them is told by the addend.
                        let at = place.offset as i64 + addend + machine::behind(&relocation);
                        place.offset = u64::try_from(at)?;
                        self.fingerprint(place, open)?.hash(&mut hash);
                    } else {
                        addend.hash(&mut hash);
                        self.fingerprint(place, open)?.hash(&mut hash);
                    }
                }
            }
        }
        bytes.hash(&mut hash);
        open.remove(&place.section);
        Ok(hash.finish())
    }
}

/// Whether a constant is a `core::panic::Location`: a file's name (a pointer and
/// its length), a line and a column.
fn is_location(section: &object::Section<'_, '_>) -> bool {
    let named = section
        .name()
        // Windows has all of them in sections of one name.
        .is_ok_and(|name| name.contains("alloc_") || name.contains("anon.") || name == ".rdata");
    section.size() == 24
        && matches!(
            section.kind(),
            SectionKind::ReadOnlyData | SectionKind::ReadOnlyDataWithRel | SectionKind::Data
        )
        && named
        && section.relocations().count() == 1
        && section.relocations().next().is_some_and(|(at, _)| at == 0)
        && section.data().is_ok_and(|bytes| {
            let number = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
            // A line and a column count from one, and few lines are this long.
            (1..1 << 20).contains(&number(16)) && (1..1 << 10).contains(&number(20))
        })
}

/// The object files of a compiled crate.
fn files(bytes: &[u8]) -> Result<Vec<File<'_>>> {
    let archive = object::read::archive::ArchiveFile::parse(bytes)?;
    let mut files = Vec::new();
    for member in archive.members() {
        let member = member?;
        let name = String::from_utf8_lossy(member.name());
        if name.ends_with(".o") || name.ends_with(".obj") {
            files.push(File::parse(member.data(bytes)?)?);
        }
    }
    Ok(files)
}

/// Whether a compiled crate has `name` for others to use.
pub fn has(bytes: &[u8], name: &str) -> bool {
    let archive = object::read::archive::ArchiveFile::parse(bytes).ok();
    let symbols = archive.and_then(|archive| archive.symbols().ok().flatten());
    symbols
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .any(|symbol| plain_name(&String::from_utf8_lossy(symbol.name())) == name)
}

fn place(
    object: usize,
    file: &File<'_>,
    index: SectionIndex,
    symbol: &object::Symbol<'_, '_>,
) -> Result<Place> {
    let section = file.section_by_index(index)?;
    Ok(Place {
        section: Section {
            object,
            index: index.0,
        },
        offset: symbol.address() - section.address(),
    })
}

fn symbol_name<'a>(symbol: &object::Symbol<'a, '_>) -> &'a str {
    plain_name(symbol.name().unwrap_or(""))
}

/// `work` on each of `items`, on all processors.
fn in_parallel<T: Sync, R: Send>(
    items: &[T],
    work: impl Fn(&T) -> Result<R> + Sync,
) -> Result<Vec<R>> {
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let size = items.len().div_ceil(threads).max(1);
    std::thread::scope(|scope| {
        let parts: Vec<_> = items
            .chunks(size)
            .map(|part| scope.spawn(|| part.iter().map(&work).collect::<Result<Vec<R>>>()))
            .collect();
        let mut all = Vec::with_capacity(items.len());
        for part in parts {
            all.extend(part.join().expect("a reader of a library panicked")?);
        }
        Ok(all)
    })
}
