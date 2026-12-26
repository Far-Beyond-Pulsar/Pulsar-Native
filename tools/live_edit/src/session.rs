//! Bringing the edits of a crate into the running program.

use std::cell::RefCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use live_edit_link::CompileError;
use memmap2::Mmap;
use source_changes::{Edited, ProgramChange, Sources, compare_program};
use tracing::debug;

use crate::compile::{Errors, Workshop};
use crate::disk;
use crate::image::Image;
use crate::library::Library;
use crate::link::{Linker, Missing, Patch, system};
use crate::packages::{Package, Packages};
use crate::plan::{Plan, Refusal, Versions};
use crate::process::{Pause, Process};
use crate::snapshot::{Call, Snapshot};

/// What became of an edit.
#[derive(Debug)]
pub enum Outcome {
    /// Nothing the program does is different.
    Nothing,
    /// The program has nothing that could be replaced: what was edited is not used
    /// yet, or is only there as a part of other functions.
    Absent,
    /// The program does the new thing.
    Live(Live),
    /// The compiler does not accept it.
    Errors(Vec<CompileError>),
    /// It needs a new start: why.
    Restart(String),
}

/// What a patch took.
#[derive(Clone, Copy, Debug)]
pub struct Live {
    pub compiled: Duration,
    /// Everything else, from finding what changed to the program going on.
    pub applied: Duration,
    pub pause: Pause,
    /// How many functions lead to their new version now, and how many are new or
    /// have the old one beside them.
    pub redirected: usize,
    pub replaced: usize,
}

/// One compiled crate of the program: a package can be in it more than once,
/// with other features.
struct Unit {
    workshop: Workshop,
    /// What the program has of it, patches included.
    library: PathBuf,
    call: Call,
}

/// A running program and the source it was built from.
pub struct Session {
    packages: Packages,
    /// What the program was made from, patches included.
    sources: BTreeMap<String, Sources>,
    snapshot: Snapshot,
    process: Process,
    images: Vec<Image>,
    /// The images, each with a unit, in which that unit's own things were looked for.
    learned: HashSet<(PathBuf, PathBuf)>,
    units: HashMap<PathBuf, Unit>,
    /// For each unit, which package uses a name of it.
    users: HashMap<PathBuf, HashMap<String, Option<String>>>,
    folder: PathBuf,
}

/// The text of every package.
pub fn read_sources(packages: &Packages) -> Result<BTreeMap<String, Sources>> {
    let read = |(name, package): (&str, &Package)| Ok((name.to_owned(), package.sources()?));
    packages.iter().map(read).collect()
}

impl Session {
    /// For the program `process`, built from `snapshot` and `sources`. `folder` is
    /// where crates are compiled.
    pub fn new(
        packages: Packages,
        sources: BTreeMap<String, Sources>,
        snapshot: Snapshot,
        process: Process,
        folder: PathBuf,
    ) -> Self {
        Self {
            packages,
            sources,
            snapshot,
            process,
            images: Vec::new(),
            learned: HashSet::new(),
            units: HashMap::new(),
            users: HashMap::new(),
            folder,
        }
    }

    pub fn is_running(&self) -> bool {
        self.process.is_running()
    }

    /// Read what the program is made of ahead of the first edit.
    pub fn prepare(&mut self) -> Result<()> {
        self.process.images(&mut self.images)
    }

    /// Look at the source of `package` as it is now, and bring what changed into
    /// the program.
    pub fn edit(&mut self, package: &str) -> Result<Outcome> {
        let about = self.packages.get(package).context("an unknown package")?;
        let now = about.sources()?;
        let running = &self.sources[package];
        let edited = match compare_program(running, &now) {
            // Tests, comments, or a function nothing calls yet.
            ProgramChange::Nothing => None,
            ProgramChange::Code(edited) if edited == Edited::default() => None,
            ProgramChange::Code(edited) => Some(edited),
            ProgramChange::Restart(why) => return Ok(Outcome::Restart(why)),
            ProgramChange::Broken => return self.errors(package, &now),
        };
        let Some(edited) = edited else {
            self.sources.insert(package.to_owned(), now);
            return Ok(Outcome::Nothing);
        };
        self.process.images(&mut self.images)?;
        let calls = self.snapshot.calls(package).to_vec();
        let mut live: Option<Live> = None;
        for call in calls {
            match self.bring(package, &call, &edited, &now)? {
                Outcome::Absent => {}
                Outcome::Live(new) => {
                    live = Some(match live {
                        Some(live) => live.and(new),
                        None => new,
                    });
                }
                other => return Ok(other),
            }
        }
        self.sources.insert(package.to_owned(), now);
        Ok(live.map_or(Outcome::Absent, Outcome::Live))
    }

    /// Whether an edit of `package` waits: its code is other than the program's.
    /// Comments, formatting and an edit that was taken back are not.
    pub fn is_changed(&self, package: &str) -> bool {
        // One that cannot be read is looked at again when it is to go in.
        let now = self.packages.get(package).map(Package::sources);
        let (Some(running), Some(Ok(now))) = (self.sources.get(package), now) else {
            return true;
        };
        match compare_program(running, &now) {
            ProgramChange::Nothing => false,
            ProgramChange::Code(edited) => edited != Edited::default(),
            ProgramChange::Restart(_) | ProgramChange::Broken => true,
        }
    }

    /// The packages of `edited` that `package` uses. It is compiled against them
    /// as they were built, so it does not see what is new in them.
    pub fn edited_dependencies(&self, package: &str, edited: &BTreeSet<String>) -> Vec<String> {
        let uses = |other: &&String| {
            other.as_str() != package
                && self.snapshot.calls(other).iter().any(|call| {
                    let users = self.snapshot.dependents(call);
                    users.iter().any(|(user, _)| *user == package)
                })
        };
        edited.iter().filter(uses).cloned().collect()
    }

    /// What the compiler has to say about source that is no Rust.
    fn errors(&mut self, package: &str, now: &Sources) -> Result<Outcome> {
        for call in self.snapshot.calls(package).to_vec() {
            let compiled = match self.unit(package, &call)? {
                Ok(unit) => unit.workshop.compile(now)?.map(drop),
                Err(errors) => Err(errors),
            };
            if let Err(Errors(errors)) = compiled {
                return Ok(Outcome::Errors(errors));
            }
        }
        Ok(Outcome::Restart("the source could not be read".to_owned()))
    }

    /// Compile one unit of `package` with the source `now`, and patch every image
    /// that has it.
    fn bring(
        &mut self,
        package: &str,
        call: &Call,
        edited: &Edited,
        now: &Sources,
    ) -> Result<Outcome> {
        let path = call.library().context("the call makes no library")?;
        let started = Instant::now();
        let compiled = match self.unit(package, call)? {
            Ok(unit) => unit.workshop.compile(now)?,
            Err(errors) => Err(errors),
        };
        let new_path = match compiled {
            Ok(library) => library,
            Err(Errors(errors)) => return Ok(Outcome::Errors(errors)),
        };
        let unit = &self.units[&path];
        let compiled = started.elapsed();
        let started = Instant::now();

        let (old_bytes, new_bytes) = (map(&unit.library)?, map(&new_path)?);
        let (old, mut new) = (Library::read(&old_bytes)?, Library::read(&new_bytes)?);
        let optimised = unit.workshop.compiles_differently();
        if optimised {
            new.look_for_agreed()?;
        }
        debug!(took = ?started.elapsed(), "read both versions");
        let nameless = if edited.functions.iter().any(|function| function.new_shape) {
            source_changes::nameless_functions(now)
        } else {
            BTreeSet::new()
        };
        let versions = Versions {
            crate_name: unit.call.value("--crate-name").unwrap_or(package),
            old: &old,
            new: &new,
            edited,
            nameless: &nameless,
            optimised,
        };
        let own = own_name(&unit.call);
        let built = self.snapshot.dependents(&unit.call);
        let edited = built.iter().filter_map(|(package, path)| {
            let unit = self.units.get(path)?;
            (unit.library != *path).then(|| (*package, unit.library.clone()))
        });
        let users = Users {
            edited: edited.collect(),
            built,
            known: RefCell::new(self.users.entry(path.clone()).or_default()),
        };
        let changed = versions.changes()?;
        debug!(took = ?started.elapsed(), changed = changed.names.len(), "compared them");
        for image in &mut self.images {
            let mut names = old.functions.keys().filter(|name| name.contains(&own));
            if names.any(|name| image.get(name).is_some())
                && !self.learned.contains(&(path.clone(), image.path.clone()))
            {
                // The very code the program was linked from.
                let built = map(&path)?;
                let mut built = Library::read(&built)?;
                system::learn(image, &built)?;
                if optimised {
                    built.look_for_agreed()?;
                    let agreed = built.agreed.iter();
                    image.agreed.extend(agreed.map(|name| (*name).to_owned()));
                }
                self.learned.insert((path.clone(), image.path.clone()));
                debug!(took = ?started.elapsed(), image = image.name(), "found its things");
            }
        }
        let mut plans = Vec::new();
        for (index, image) in self.images.iter().enumerate() {
            let mut names = changed.names.iter().filter(|name| name.contains(&own));
            if !names.any(|name| image.get(name).is_some()) {
                continue;
            }
            let plan = match versions.plan(&changed, image, &|name| users.of(name))? {
                Ok(plan) => plan,
                Err(Refusal(why)) => return Ok(Outcome::Restart(why)),
            };
            debug!(image = image.name(), ?plan, "planned");
            plans.push((index, plan, self.process.room(image)?));
        }
        if plans.is_empty() {
            // What is edited next can use it.
            self.units.get_mut(&path).context("just used")?.library = new_path;
            return Ok(Outcome::Absent);
        }
        // What cannot be tied to the program needs a new start as well.
        let patches = match self.link(&new_bytes, &plans, optimised) {
            Ok(patches) => patches,
            Err(error) => return Ok(Outcome::Restart(format!("{error:#}"))),
        };
        debug!(took = ?started.elapsed(), "linked");
        let pause = self.process.apply(&patches, &self.images)?;
        let live = Live {
            compiled,
            applied: started.elapsed(),
            pause,
            redirected: patches.iter().map(|patch| patch.redirects.len()).sum(),
            replaced: patches
                .iter()
                .map(|patch| patch.replaced.len() + patch.agreed.len())
                .sum(),
        };
        for ((home, ..), patch) in plans.into_iter().zip(patches) {
            for (name, thing) in patch.replaced {
                self.images[home].moved(name, thing);
            }
            self.images[home].agreed.extend(patch.agreed);
            for (name, thing) in patch.new {
                self.images[home].add(&name, thing);
            }
        }
        let unit = self.units.get_mut(&path).context("just used")?;
        unit.library = new_path;
        Ok(Outcome::Live(live))
    }

    /// Make the patches, each for an image and an address. What they use and the
    /// program lacks is taken from the crates that have it.
    fn link(
        &self,
        new: &[u8],
        plans: &[(usize, Plan, u64)],
        optimised: bool,
    ) -> Result<Vec<Patch>> {
        let mut suppliers: BTreeMap<PathBuf, Mmap> = BTreeMap::new();
        loop {
            let mut library = Library::read(new)?;
            for supplier in suppliers.values() {
                library.supply(supplier)?;
            }
            if optimised {
                library.look_for_agreed()?;
            }
            let patches: Result<Vec<Patch>> = plans
                .iter()
                .map(|(home, plan, room)| {
                    Linker::link(&library, plan, &self.images[*home], &self.images, *room)
                })
                .collect();
            let error = match patches {
                Ok(patches) => return Ok(patches),
                Err(error) => error,
            };
            let Some(Missing(name)) = error.downcast_ref() else {
                return Err(error);
            };
            let supplier = self.snapshot.supplier(name)?;
            debug!(name, ?supplier, "missing");
            let path = match supplier {
                Some(path) if !suppliers.contains_key(&path) => path,
                _ => return Err(error),
            };
            // It can have been edited too.
            let unit = self.units.get(&path);
            let bytes = map(unit.map_or(&path, |unit| &unit.library))?;
            suppliers.insert(path, bytes);
        }
    }

    /// The unit that `call` compiles, made ready the first time. One that was
    /// optimised with others is then compiled as it was, to compare edits with.
    fn unit(&mut self, package: &str, call: &Call) -> Result<Result<&mut Unit, Errors>> {
        let path = call.library().context("the call makes no library")?;
        let about = self.packages.get(package).context("an unknown package")?;
        let entry = match self.units.entry(path) {
            Entry::Occupied(entry) => {
                let unit = entry.into_mut();
                unit.workshop.tidy(&unit.library);
                return Ok(Ok(unit));
            }
            Entry::Vacant(entry) => entry,
        };
        let folder = self
            .folder
            .join(entry.key().file_stem().unwrap_or_default());
        disk::remove(&folder)?;
        let running = &self.sources[package];
        let mut workshop = Workshop::new(call, about, running, &folder)?;
        let mut library = entry.key().clone();
        if workshop.compiles_differently() {
            library = match workshop.compile(running)? {
                Ok(library) => library,
                Err(errors) => return Ok(Err(errors)),
            };
        }
        Ok(Ok(entry.insert(Unit {
            workshop,
            library,
            call: call.clone(),
        })))
    }
}

impl Live {
    fn and(self, other: Self) -> Self {
        Self {
            compiled: self.compiled + other.compiled,
            applied: self.applied + other.applied,
            pause: Pause {
                took: self.pause.took.max(other.pause.took),
                threads: other.pause.threads,
            },
            redirected: self.redirected + other.redirected,
            replaced: self.replaced + other.replaced,
        }
    }
}

/// How the name of everything in the crate, or compiled for a type of it, says so.
fn own_name(call: &Call) -> String {
    let name = call.value("--crate-name").unwrap_or_default();
    format!("{}{name}", name.len())
}

/// The crates that use another one, and what they were asked about.
struct Users<'a> {
    /// As the program was built. What they use never changes, so it is asked once.
    built: Vec<(&'a str, PathBuf)>,
    /// As they are after an edit.
    edited: Vec<(&'a str, PathBuf)>,
    known: RefCell<&'a mut HashMap<String, Option<String>>>,
}

impl Users<'_> {
    /// The package that refers to `name`, if one does.
    fn of(&self, name: &str) -> Result<Option<String>> {
        if let Some(package) = find(&self.edited, name)? {
            return Ok(Some(package));
        }
        let known = self.known.borrow().get(name).cloned();
        if let Some(known) = known {
            return Ok(known);
        }
        let found = find(&self.built, name)?;
        let mut known = self.known.borrow_mut();
        known.insert(name.to_owned(), found.clone());
        Ok(found)
    }
}

/// The package whose library has `name` in it.
fn find(libraries: &[(&str, PathBuf)], name: &str) -> Result<Option<String>> {
    let finder = memchr::memmem::Finder::new(name);
    for (package, library) in libraries {
        if finder.find(&map(library)?).is_some() {
            return Ok(Some((*package).to_owned()));
        }
    }
    Ok(None)
}

/// A library of the kept build, or one compiled here.
fn map(library: &Path) -> Result<Mmap> {
    // SAFETY: these files are this program's own, and nobody writes them again.
    unsafe { disk::map(library) }
}
