//! Following what another program changed in the files of the open level
//! (`level_files::Outside`): a checkout, a merge, a sync.
//!
//! An object without unsaved edits becomes what its file says, in place, so its
//! entity and its place in the selection stay. One that is edited here too is
//! left alone, here and on the disk, until somebody chooses.
//!
//! The work is in steps so that the scene is only locked where it has to be:
//! [`scan`] reads the files, [`look_here`] copies what is needed of the world,
//! [`plan`] works out what to do and reads the objects, and [`apply`] does it.

mod apply;
mod here;

pub(crate) use apply::apply;
pub(crate) use here::look_here;
use here::Here;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, PoisonError};

use engine_backend::scene::level_streaming::layers;
use engine_fs::watchers::Touched;
use level_files::{Changed, Outside, Region, RegionSize, SplitLevel};
use pulsar_class::ClassRegistry;
use serde_json::Value;

use super::level_io::{self, PreparedLevel};
use super::split_files::{lock, ClosedObject, Handle, OnDisk};
use super::{ObjectId, ObjectType};

/// The most changed objects that are compared and followed. They are changed
/// under one lock of the scene, which the editor waits for. A guess; a placed
/// class costs most.
const MOST: usize = 500;

/// What somebody chose for objects that are changed here and in their files.
#[derive(Clone, Debug)]
pub(crate) enum Choice {
    /// The next save writes over the files.
    Keep(Vec<ObjectId>),
    /// [`Self::Keep`] for the level's own settings.
    KeepHeader,
    /// [`Self::Keep`] for the whole of a level in one file.
    KeepFile,
    /// The level is opened again from its one file.
    TakeFile,
    /// They become what their files say.
    Take(Vec<ObjectId>),
}

/// What is left to say after a look at the files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Report {
    /// Why the files cannot be compared with the open level at all.
    pub not_split: Option<String>,
    /// The level's own settings are others in the files.
    pub header: bool,
    /// The level is in one file, and that is another one than was read.
    pub file_changed: bool,
    /// Objects that need a [`Choice`].
    pub conflicts: Vec<Conflict>,
    /// How many changed objects the open level does not follow.
    pub waiting: usize,
    /// Files that are no object, and what is wrong with them.
    pub unreadable: Vec<(PathBuf, String)>,
    /// Only another look can tell whether a file is gone
    /// (`level_files::Outside::look_again`).
    pub look_again: bool,
}

/// An object that is changed here and in its file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Conflict {
    pub id: ObjectId,
    /// Its name here, or in its file when it is deleted here.
    pub name: String,
    /// Its file is gone.
    pub deleted_there: bool,
}

/// The files, and what was known of them when they were compared.
pub(crate) struct Scan {
    files: Handle,
    on_disk: OnDisk,
    revision: u64,
    level: SplitLevel,
    outside: Outside,
}

impl Scan {
    /// The objects whose files changed or went.
    fn ids(&self) -> impl Iterator<Item = &ObjectId> {
        let changed = self.outside.changed.iter().map(|it| &it.descriptor.id);
        changed.chain(&self.outside.deleted)
    }

    /// Whether [`plan`] has something to compare: a change of objects, and not
    /// more of them than are followed.
    pub(crate) fn needs_plan(&self) -> bool {
        (1..=MOST).contains(&self.ids().count())
    }

    /// What there is to say without a [`plan`].
    pub(crate) fn report(&self) -> Report {
        let changed = self.ids().count();
        Report {
            not_split: self.outside.not_split.clone(),
            header: self.outside.header,
            file_changed: false,
            conflicts: Vec::new(),
            waiting: if changed > MOST { changed } else { 0 },
            unreadable: self.outside.unreadable.clone(),
            look_again: self.outside.look_again,
        }
    }

    /// Whether no save ended and no region changed since.
    pub(crate) fn is_current(&self) -> bool {
        lock(&self.files).revision == self.revision
    }
}

/// Compare the files of the open level with what is known of them, after what
/// `choices` say to keep: those that `touched` names, and those that differed
/// before. A save that is written meanwhile, here or in another window, is waited
/// for: only for a worker, which holds no lock.
pub(crate) fn scan(files: &Handle, touched: &Touched, choices: &[Choice]) -> Result<Scan, String> {
    let failed = |error| format!("Failed to compare the level with its files: {error:#}");
    let (on_disk, revision) = {
        let files = lock(files);
        (files.on_disk.clone(), files.revision)
    };
    // A copy: reading every file takes long, and an undo may need the lock.
    let level = {
        let mut level = on_disk.level();
        for choice in choices {
            match choice {
                Choice::Keep(ids) => level.keep(&on_disk.path, ids).map_err(failed)?,
                Choice::KeepHeader => level.keep_header(&on_disk.path).map_err(failed)?,
                // The last two are of a level in one file, which is not compared here.
                Choice::Take(_) | Choice::KeepFile | Choice::TakeFile => {}
            }
        }
        level.clone()
    };
    let outside = {
        let stamps = on_disk.stamps.lock();
        let mut stamps = stamps.unwrap_or_else(PoisonError::into_inner);
        let outside = level.outside(&on_disk.path, touched, &mut stamps);
        outside.map_err(failed)?
    };
    Ok(Scan {
        files: Arc::clone(files),
        on_disk,
        revision,
        level,
        outside,
    })
}

/// What to do with the open level.
pub(crate) struct Plan {
    files: Handle,
    on_disk: OnDisk,
    revision: u64,
    /// What is known of the files once it is done.
    next: SplitLevel,
    /// The objects to change or to bring, as their files have them.
    prepared: PreparedLevel,
    deleted: Vec<ObjectId>,
    /// Those that are under another object afterwards, by their files or
    /// because their parent came or went, with the one they are under before.
    moved: Vec<(ObjectId, Option<ObjectId>)>,
    /// Those whose place among their siblings is the one in the files.
    placed: Vec<ObjectId>,
    regions: HashMap<ObjectId, Region>,
    closed_objects: BTreeMap<ObjectId, ClosedObject>,
    /// The objects it changes as they were then ([`here::state_of`]); `None`: not in
    /// the level.
    before: Vec<(ObjectId, Option<Value>)>,
}

impl Plan {
    /// Every object that is not the same afterwards, those that are under
    /// another one and those in closed regions too.
    pub(crate) fn touched(&self) -> HashSet<ObjectId> {
        let changed = self.before.iter().map(|(id, _)| id);
        let all = changed.chain(self.moved.iter().map(|(id, _)| id));
        all.chain(&self.prepared.object_ids).cloned().collect()
    }

    /// How many objects it changes, brings or takes out.
    pub(crate) fn objects(&self) -> usize {
        self.before.len()
    }
}

/// What to say and, if anything can be followed, what to do. `None`: the files
/// changed again meanwhile, so look again.
pub(crate) fn plan(
    scan: &Scan,
    here: Here,
    choices: &[Choice],
    registry: &ClassRegistry,
) -> Result<Option<(Report, Option<Plan>)>, String> {
    let outside = &scan.outside;
    let mut conflicts = match here.unsaved(&scan.level)? {
        Some(unsaved) => outside.conflicts(&unsaved),
        None => HashSet::new(),
    };
    for choice in choices {
        if let Choice::Take(ids) = choice {
            for id in ids {
                conflicts.remove(id);
            }
        }
    }
    let mut report = scan.report();
    report.conflicts = listed(outside, &conflicts, &here);

    let mut left_out = conflicts;
    let next = loop {
        let next = Next::new(&scan.level, outside, &left_out, &here);
        let mut cannot = next.homeless(&here);
        cannot.extend(next.rings(&here));
        if cannot.is_empty() {
            break next;
        }
        left_out.extend(cannot);
    };
    report.waiting = left_out.len() - report.conflicts.len();
    if next.changed.is_empty() && next.deleted.is_empty() {
        return Ok(Some((report, None)));
    }
    let plan = next.into_plan(scan, here, registry)?;
    Ok(plan.map(|plan| (report, Some(plan))))
}

/// The `conflicts` in the order of the files, by the name they have here.
fn listed(outside: &Outside, conflicts: &HashSet<ObjectId>, here: &Here) -> Vec<Conflict> {
    let changed = outside.changed.iter().map(|it| &it.descriptor);
    let changed = changed.map(|it| (&it.id, &it.name, false));
    let deleted = outside.deleted.iter().map(|id| (id, id, true));
    let names = here.names();
    let all = changed.chain(deleted);
    let all = all.filter(|(id, ..)| conflicts.contains(*id));
    let conflict = |(id, name, deleted_there): (&ObjectId, &String, bool)| Conflict {
        id: id.clone(),
        name: names.get(id.as_str()).copied().unwrap_or(name).clone(),
        deleted_there,
    };
    all.map(conflict).collect()
}

/// The level once some changes are followed.
struct Next<'a> {
    level: SplitLevel,
    changed: HashMap<&'a str, &'a Changed>,
    deleted: Vec<ObjectId>,
    moved: Vec<ObjectId>,
    regions: HashMap<ObjectId, Region>,
    /// The objects to read: those here, and those that come in.
    read: BTreeSet<ObjectId>,
}

impl<'a> Next<'a> {
    fn new(
        level: &SplitLevel,
        outside: &'a Outside,
        left_out: &HashSet<ObjectId>,
        here: &Here,
    ) -> Self {
        let changed = outside.changed.iter();
        let changed: Vec<&Changed> = changed
            .filter(|it| !left_out.contains(&it.descriptor.id))
            .collect();
        let deleted = outside.deleted.iter().filter(|id| !left_out.contains(*id));
        let deleted: Vec<ObjectId> = deleted.cloned().collect();
        let mut level = level.clone();
        let moved = level.follow(&changed, &deleted);
        let regions = regions(&level, here.closed.size, &here.regions, &changed);
        let changed: HashMap<_, _> = changed
            .into_iter()
            .map(|it| (it.descriptor.id.as_str(), it))
            .collect();

        let closed = here.closed_objects.keys().map(String::as_str);
        let closed = closed.filter(|id| level.order_of(id).is_some());
        let is_open = |id: &str| {
            let region = regions.get(id);
            region.is_none_or(|region| !here.closed.regions.contains(region))
        };
        let read = changed.keys().copied().chain(closed);
        let read = read.filter(|id| here.ids.contains(*id) || is_open(id));
        let read = read.map(str::to_owned).collect();
        Self {
            level,
            changed,
            deleted,
            moved,
            regions,
            read,
        }
    }

    /// The changes that put an object under one that is not in the world: it is
    /// in a closed region, or deleted here and not saved.
    fn homeless(&self, here: &Here) -> Vec<ObjectId> {
        let moved = self.moved.iter().filter(|id| here.ids.contains(*id));
        let mut homeless = Vec::new();
        for id in self.read.iter().chain(moved) {
            let Some(parent) = self.level.parent_of(id) else {
                continue;
            };
            if here.ids.contains(parent) || self.read.contains(parent) {
                continue;
            }
            // Either it moved there, or its parent came back.
            let mut change = [id.as_str(), parent].into_iter();
            homeless.extend(change.find(|id| self.changed.contains_key(id)));
        }
        homeless.into_iter().map(str::to_owned).collect()
    }

    /// The changes that would put an object under itself: under one that was put
    /// under it here, which no file says yet.
    fn rings(&self, here: &Here) -> Vec<ObjectId> {
        let mut rings = Vec::new();
        if here.moved.is_empty() {
            return rings;
        }
        for id in self.read.iter().chain(&self.moved) {
            let mut path = vec![id.as_str()];
            while let Some(parent) = self.parent_then(here, path[path.len() - 1]) {
                if let Some(start) = path.iter().position(|it| *it == parent) {
                    let ring = path[start..].iter();
                    // The world had none, so the files closed it.
                    let change = ring.copied().find(|id| self.changed.contains_key(id));
                    rings.extend(change.map(str::to_owned));
                    break;
                }
                path.push(parent);
            }
        }
        rings
    }

    /// The object that `id` is under once this is carried out.
    fn parent_then<'b>(&'b self, here: &'b Here, id: &str) -> Option<&'b str> {
        // What was moved here stays where it was put, unless its file changed.
        let moved = here.moved.get(id).filter(|_| !self.read.contains(id));
        match moved {
            Some(parent) => parent.as_deref(),
            None => self.level.parent_of(id),
        }
    }

    /// Read the objects. `None` when a file is not what the scan found.
    fn into_plan(
        mut self,
        scan: &Scan,
        here: Here,
        registry: &ClassRegistry,
    ) -> Result<Option<Plan>, String> {
        let path = &scan.on_disk.path;
        let read = self.level.read_some(path, &self.read);
        let read = read.map_err(|e| format!("Failed to read the changed objects: {e:#}"))?;
        // One went meanwhile. The level must not know a file it does not show.
        let found = read.level["objects"].as_array().map_or(0, Vec::len);
        if found != self.read.len() {
            return Ok(None);
        }
        // The history hears of all of them: they are in `Plan::touched`.
        self.level.know(&read.files);
        if !self.changed.values().all(|it| self.level.knows(it)) {
            return Ok(None);
        }
        let mut prepared = level_io::prepare_level_value_for_hydration(read.level, path, registry)
            .map_err(|error| format!("{error:#}"))?;
        for object in &mut prepared.objects {
            // Read alone, it has no parent that is not read with it.
            object.parent = self.level.parent_of(&object.id).map(str::to_owned);
        }
        prepared.object_ids = prepared.objects.iter().map(|it| it.id.clone()).collect();
        prepared.read_classes();

        let mut closed_objects = here.closed_objects;
        closed_objects.retain(|id, _| !self.read.contains(id) && self.level.order_of(id).is_some());
        for (id, changed) in &self.changed {
            let closed = self.regions.get(*id).filter(|_| !self.read.contains(*id));
            let Some(region) = closed.copied() else {
                continue;
            };
            let head = &changed.descriptor;
            let object_type = serde_json::from_value(head.object_type.clone());
            let place = closed_objects.get(*id).map(|it| it.place);
            let object = ClosedObject {
                name: head.name.clone(),
                object_type: object_type.unwrap_or(ObjectType::Empty),
                parent: None,
                region,
                place: place.unwrap_or_else(|| pulsar_scene_model::next_sibling_place().0),
                layer: layers::named_in_head(&head.more).map(str::to_owned),
            };
            closed_objects.insert((*id).to_owned(), object);
        }
        for (id, object) in &mut closed_objects {
            object.parent = self.level.parent_of(id).map(str::to_owned);
            object.region = self.regions.get(id).copied().unwrap_or(object.region);
        }

        let changed = self.changed.keys();
        let placed = changed.filter(|id| scan.level.order_of(id) != self.level.order_of(id));
        let placed: BTreeSet<ObjectId> = placed
            .map(|id| (*id).to_owned())
            .chain(self.moved.iter().cloned())
            .collect();
        let changed = self.changed.keys().map(|id| (*id).to_owned());
        let before = changed.chain(self.deleted.iter().cloned());
        let before = before.map(|id| {
            let state = here.states.get(&id).cloned();
            (id, state)
        });
        let moved = self.moved.into_iter().map(|id| {
            let from = scan.level.parent_of(&id).map(str::to_owned);
            (id, from)
        });
        Ok(Some(Plan {
            files: Arc::clone(&scan.files),
            on_disk: scan.on_disk.clone(),
            revision: scan.revision,
            prepared,
            placed: placed.into_iter().collect(),
            closed_objects,
            before: before.collect(),
            moved: moved.collect(),
            next: self.level,
            deleted: self.deleted,
            regions: self.regions,
        }))
    }
}

/// The region of every object of `level`: the one its topmost parent stands in,
/// which is `known` unless that parent is among the `changed`.
fn regions(
    level: &SplitLevel,
    size: RegionSize,
    known: &HashMap<ObjectId, Region>,
    changed: &[&Changed],
) -> HashMap<ObjectId, Region> {
    let changed = changed.iter().map(|it| &it.descriptor);
    let changed: HashMap<&str, Option<Region>> = changed
        .map(|it| (it.id.as_str(), it.region(size)))
        .collect();
    let region = |id: &str| {
        let mut top = id;
        while let Some(parent) = level.parent_of(top) {
            top = parent;
        }
        match changed.get(top) {
            Some(region) => *region,
            None => known.get(top).copied(),
        }
    };
    let ids = level.ids();
    ids.filter_map(|id| Some((id.to_owned(), region(id)?)))
        .collect()
}
