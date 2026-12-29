//! What another program changed in the files of a split level since they were
//! read or written: a checkout, a merge, a sync, another window. A save that
//! failed must not look like one.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};
use engine_fs::virtual_fs;
use engine_fs::watchers::Touched;
use rayon::prelude::*;
use serde_json::Value;

use crate::index::stamp;
use crate::journal::{self, Changes};
use crate::object::{file_of, files_in, lost_parents, object_files, Descriptor, Object};
use crate::split::{header_text, packed, Known, SplitLevel, NO_FILE, UNKNOWN};
use crate::{hash_of, is_split, objects_folder, Heads};

/// What the files hold that the level does not know of.
#[derive(Debug, Default)]
pub struct Outside {
    /// Why the level cannot be compared: it is one file, or its header cannot
    /// be read. Nothing is said of its objects then.
    pub not_split: Option<String>,
    /// The level's own settings are others.
    pub header: bool,
    /// Objects whose files are new or hold something else.
    pub changed: Vec<Changed>,
    /// Objects that had no file at this look and the one before.
    pub deleted: Vec<String>,
    /// Files that are no object, half written or with the marks of a merge, and
    /// what is wrong with them.
    pub unreadable: Vec<(PathBuf, String)>,
    /// A file was not there for the first time. Many programs replace a file by
    /// deleting it and writing it again, so only another look can tell.
    pub look_again: bool,
}

/// An object whose file is new or holds something else.
#[derive(Clone, Debug)]
pub struct Changed {
    /// What the file says the object is.
    pub descriptor: Descriptor,
    hash: [u8; 32],
}

/// What the looks before found, so that a later one reads only the files with
/// another size or time.
#[derive(Debug, Default)]
pub struct Stamps {
    /// The size and time of a file, and the hash of what it held.
    files: HashMap<PathBuf, ((u64, u128), [u8; 32])>,
    /// Files that are not as the level knows them. Each look has them again:
    /// its result is all there is to say, not only what is new.
    differ: BTreeSet<PathBuf>,
    /// Those of them that were not there.
    gone: HashSet<PathBuf>,
    /// The folder of the objects was not there.
    no_folder: bool,
}

/// The files that one look checks.
struct Check<'a> {
    files: Vec<PathBuf>,
    /// The objects whose files the look tells of, by file: one that is not
    /// found is gone.
    known: HashMap<PathBuf, (&'a String, &'a Known)>,
    /// Every file of the level.
    all: bool,
}

/// What a save would write (its hash) or delete (`None`), by object.
#[derive(Debug, Default)]
pub struct Unsaved(HashMap<String, Option<[u8; 32]>>);

impl Outside {
    /// The objects that are changed both in their files and in `unsaved`, and
    /// not in the same way.
    pub fn conflicts(&self, unsaved: &Unsaved) -> HashSet<String> {
        let changed = self.changed.iter();
        let changed = changed.map(|it| (&it.descriptor.id, Some(it.hash)));
        let all = changed.chain(self.deleted.iter().map(|id| (id, None)));
        let differ = all.filter(|(id, theirs)| unsaved.0.get(*id).is_some_and(|it| it != theirs));
        differ.map(|(id, _)| id.clone()).collect()
    }
}

/// The hash of the header `path` as a save compares it. An error when that is
/// not the header of a split level.
pub(crate) fn header_on_disk(path: &Path) -> Result<[u8; 32]> {
    let bytes = virtual_fs::read_file(path)
        .context("the level's file cannot be read; Save As writes the level somewhere else")?;
    let header: Value = serde_json::from_slice(&bytes).context(
        "another program left the level's file unfinished or with the marks of a merge; \
         repair it, or use Save As",
    )?;
    anyhow::ensure!(
        is_split(&header),
        "another program made the level one file; open it again, or use Save As"
    );
    Ok(hash_of(&header_text(&header)?))
}

enum Found {
    Same,
    Changed(Box<Changed>),
    /// The file of another object: opening the level says so.
    Other,
    Unreadable(String),
    /// It is not there.
    Gone,
}

impl Known {
    /// Whether the file may hold what has the hash `now` (`None`: it is not
    /// there) without another program's doing.
    pub(crate) fn fits(&self, now: Option<[u8; 32]>) -> bool {
        let known = Some(self.hash).filter(|hash| *hash != NO_FILE);
        now == known || self.maybe == Some(now)
    }
}

impl SplitLevel {
    /// The objects of `changes`, which make this level `next`, whose files hold
    /// neither what is known of them nor what the change leaves: sorted.
    /// `changes` has looked at the files.
    pub(crate) fn conflicts(&self, changes: &Changes, next: &Self) -> Vec<String> {
        let differs = |id: &str, new: Option<[u8; 32]>| {
            let file = file_of(id);
            let finds = |hash| changes.finds(&file, hash);
            let known = self.objects.get(id);
            let hash = known.map(|it| it.hash).filter(|hash| *hash != NO_FILE);
            let maybe = known.and_then(|it| it.maybe);
            !finds(new) && !finds(hash) && !maybe.is_some_and(finds)
        };
        let written = next.objects.par_iter().filter(|(id, known)| {
            changes.write.contains_key(&file_of(id)) && differs(id, Some(known.hash))
        });
        let deleted = self.objects.par_iter().filter(|(id, _)| {
            // What is neither in the level nor deleted is in `next` too.
            !next.objects.contains_key(*id) && differs(id, None)
        });
        let all = written.chain(deleted).map(|(id, _)| id.clone());
        let mut all: Vec<String> = all.collect();
        all.sort_unstable();
        all
    }

    /// The save that was to do `changes`, and to make this `next`, failed. Each of
    /// their files may hold what it did before or what the save wrote, so the next
    /// save writes or deletes all of them again, and takes neither for another
    /// program's. `on_disk`: the header before it.
    pub(crate) fn forget(&mut self, changes: &Changes, on_disk: Option<[u8; 32]>, next: Self) {
        if changes.header.is_some() {
            // Without files yet, there is nothing to compare with.
            if let Some(header) = on_disk {
                self.header = header;
                self.header_maybe = Some(next.header);
            }
        }
        let may_hold = |known: &mut Known, file: &str, new: Option<[u8; 32]>| {
            // An earlier save that failed may have got as far as this file.
            if let Some(was) = known.maybe.filter(|was| changes.finds(file, *was)) {
                known.hash = was.unwrap_or(NO_FILE);
            }
            known.maybe = Some(new);
        };
        for (id, known) in &mut self.objects {
            // What a save neither has nor deletes is in `next` too.
            if !next.objects.contains_key(id) {
                may_hold(known, &file_of(id), None);
            }
        }
        for (id, known) in next.objects {
            let file = file_of(&id);
            if changes.write.contains_key(&file) {
                let new = known.hash;
                let known = self.objects.entry(id).or_insert(Known {
                    hash: NO_FILE,
                    ..known
                });
                may_hold(known, &file, Some(new));
            }
        }
    }

    /// Compare the files of the level `path` with what is known of them: those
    /// that `touched` names and those that differed before. `stamps` is what
    /// the last look at this level left. What a save that failed may have written
    /// is no change.
    ///
    /// Like [`crate::read`] it may finish a save or wait for one, for minutes:
    /// for a worker that is not one of rayon's threads. [`Touched::All`] costs the
    /// size and time of every file of the level, twice; a file is read when
    /// those are not the ones it had when it was read last.
    pub fn outside(&self, path: &Path, touched: &Touched, stamps: &mut Stamps) -> Result<Outside> {
        journal::recover(path)?;
        let mut outside = Outside::default();
        match header_on_disk(path) {
            Ok(header) => {
                outside.header = header != self.header && Some(header) != self.header_maybe;
            }
            Err(error) => {
                outside.not_split = Some(format!("{error:#}"));
                return Ok(outside);
            }
        }
        let folder = objects_folder(path);
        // Nobody tells of each file when the whole folder comes or goes.
        let no_folder = !virtual_fs::exists(&folder)?;
        let checks = match touched {
            Touched::These(these) if !no_folder && !stamps.no_folder => {
                self.these(&folder, these, stamps)?
            }
            _ => self.all_files(&folder)?,
        };
        let Check {
            files,
            mut known,
            all,
        } = checks;
        let before: &Stamps = stamps;
        let found = files.into_par_iter().map(|file| {
            let (stamp, hash, found) = self.compare(&folder, &file, known.get(&file), before);
            (file, stamp, hash, found)
        });
        let found: Vec<_> = found.collect();

        stamps.no_folder = no_folder;
        stamps.differ.clear();
        if all {
            stamps.files.clear();
        }
        for (file, stamp, hash, found) in found {
            stamps.files.remove(&file);
            if let (Some(stamp), Some(hash)) = (stamp, hash) {
                stamps.files.insert(file.clone(), (stamp, hash));
            }
            match found {
                Found::Gone => continue,
                Found::Same | Found::Other => {}
                Found::Changed(changed) => {
                    stamps.differ.insert(file.clone());
                    outside.changed.push(*changed);
                }
                Found::Unreadable(error) => {
                    stamps.differ.insert(file.clone());
                    outside.unreadable.push((file.clone(), error));
                }
            }
            known.remove(&file);
        }
        // It is no news of an object whose file was missing before, or was deleted
        // by a save that failed.
        known.retain(|_, (_, known)| !known.fits(None));
        for (file, (id, _)) in &known {
            if stamps.gone.contains(file) {
                outside.deleted.push((*id).clone());
            } else {
                outside.look_again = true;
            }
        }
        outside.deleted.sort_unstable();
        stamps.gone = known.into_keys().collect();
        stamps.differ.extend(stamps.gone.iter().cloned());
        Ok(outside)
    }

    fn all_files(&self, folder: &Path) -> Result<Check<'_>> {
        let known = self.objects.iter();
        Ok(Check {
            files: object_files(folder)?,
            known: known.map(|it| (folder.join(file_of(it.0)), it)).collect(),
            all: true,
        })
    }

    /// The files that `these` paths name, and those that differed before.
    fn these(
        &self,
        folder: &Path,
        these: &BTreeSet<PathBuf>,
        stamps: &Stamps,
    ) -> Result<Check<'_>> {
        let mut files = stamps.differ.clone();
        let mut parts = HashSet::new();
        for path in these {
            let Some(name) = path.file_name() else {
                continue;
            };
            // By their names alone: the system may write the way to the level
            // in another manner.
            if path.extension().is_some_and(|it| it == "object") {
                let part = path.parent().and_then(Path::file_name);
                files.extend(part.map(|part| folder.join(part).join(name)));
            } else {
                parts.insert(folder.join(name));
            }
        }
        for part in &parts {
            if virtual_fs::is_dir(part) {
                files.extend(files_in(part)?);
            }
        }
        let known = self.objects.iter().filter_map(|it| {
            let file = folder.join(file_of(it.0));
            let is_in = file.parent().is_some_and(|part| parts.contains(part));
            (is_in || files.contains(&file)).then_some((file, it))
        });
        let known: HashMap<_, _> = known.collect();
        files.extend(known.keys().cloned());
        Ok(Check {
            files: files.into_iter().collect(),
            known,
            all: false,
        })
    }

    /// What `file`, which is to hold the object `known`, holds: its size and
    /// time, its hash if that is known, and what that says.
    fn compare(
        &self,
        folder: &Path,
        file: &Path,
        known: Option<&(&String, &Known)>,
        stamps: &Stamps,
    ) -> (Option<(u64, u128)>, Option<[u8; 32]>, Found) {
        // Before the content: a write in between is then seen the next time.
        let stamp = stamp(file);
        let of = known.map(|(_, known)| *known);
        let fits = |hash| of.is_some_and(|of| of.fits(Some(hash)));
        match stamps.files.get(file) {
            Some((then, hash)) => {
                if stamp.as_ref() == Some(then) && fits(*hash) {
                    return (stamp, Some(*hash), Found::Same);
                }
            }
            // What a save or a followed change wrote has another stamp.
            None => {
                let opened = known.and_then(|(id, _)| self.stamps.get(id.as_str()));
                if stamp.is_some() && stamp.as_ref() == opened {
                    let read = of.map(|of| of.hash).filter(|it| *it != UNKNOWN);
                    return (stamp, read, Found::Same);
                }
            }
        }
        let bytes = match virtual_fs::read_file(file) {
            Ok(bytes) => bytes,
            Err(_) if matches!(virtual_fs::exists(file), Ok(false)) => {
                return (None, None, Found::Gone);
            }
            Err(error) => return (stamp, None, Found::Unreadable(format!("{error:#}"))),
        };
        let hash = hash_of(&bytes);
        let found = if fits(hash) {
            Found::Same
        } else {
            match Object::from_text(&bytes) {
                Err(error) => Found::Unreadable(format!("{error:#}")),
                Ok(it) if folder.join(file_of(&it.descriptor.id)) != file => Found::Other,
                Ok(it) => Found::Changed(Box::new(Changed {
                    descriptor: it.descriptor,
                    hash,
                })),
            }
        };
        (stamp, Some(hash), found)
    }

    /// What [`Self::save_in_order`] would change, for [`Outside::conflicts`].
    /// It costs what a save costs without its writing.
    pub fn unsaved(
        &self,
        level: &Value,
        deleted: &HashSet<String>,
        places: &HashMap<String, u64>,
        heads: &Heads<'_>,
    ) -> Result<Unsaved> {
        let (_, texts) = self.texts(level, deleted, places, heads)?;
        let mut unsaved = HashMap::new();
        for (id, mine, _) in texts {
            if self.objects.get(&id).map(|known| known.hash) != Some(mine.hash) {
                unsaved.insert(id, Some(mine.hash));
            }
        }
        let gone = deleted.iter().filter(|id| self.has(id));
        unsaved.extend(gone.map(|id| (id.clone(), None)));
        Ok(Unsaved(unsaved))
    }

    /// Know the objects `changed` and `deleted` as their files have them. The
    /// objects that were there before and are under another one from now on.
    pub fn follow(&mut self, changed: &[&Changed], deleted: &[String]) -> Vec<String> {
        let parents = self.objects.iter();
        let parents: HashMap<String, Option<String>> = parents
            .map(|(id, known)| (id.clone(), known.parent.clone()))
            .collect();
        for id in deleted {
            self.objects.remove(id);
        }
        for Changed { descriptor, hash } in changed {
            let known = Known {
                hash: *hash,
                maybe: None,
                order: descriptor.order.clone(),
                parent: descriptor.parent.clone(),
                lost_parent: None,
                more: packed(&descriptor.more),
            };
            self.objects.insert(descriptor.id.clone(), known);
        }
        self.find_parents();
        let moved = self.objects.iter().filter(|(id, known)| {
            let before = parents.get(*id);
            before.is_some_and(|before| *before != known.parent)
        });
        moved.map(|(id, _)| id.clone()).collect()
    }

    /// Which parents are there, as opening the level finds it.
    fn find_parents(&mut self) {
        for known in self.objects.values_mut() {
            if known.parent.is_none() {
                known.parent = known.lost_parent.take();
            }
        }
        let parents = self.objects.iter();
        let parents: BTreeMap<&str, Option<&str>> = parents
            .map(|(id, known)| (id.as_str(), known.parent.as_deref()))
            .collect();
        for (id, parent, _) in lost_parents(&parents) {
            if let Some(known) = self.objects.get_mut(&id) {
                known.parent = None;
                known.lost_parent = Some(parent);
            }
        }
    }

    /// Whether the file of the object held the same when it was read last.
    pub fn knows(&self, changed: &Changed) -> bool {
        let known = self.objects.get(&changed.descriptor.id);
        known.is_some_and(|known| known.hash == changed.hash)
    }

    /// The object that `id` is under.
    pub fn parent_of(&self, id: &str) -> Option<&str> {
        self.objects.get(id)?.parent.as_deref()
    }

    /// The key that puts `id` among its siblings.
    pub fn order_of(&self, id: &str) -> Option<&str> {
        self.objects.get(id).map(|known| known.order.as_str())
    }

    /// The next save writes over whatever the files of the objects `ids` hold
    /// now: somebody looked at both and chose what is in the editor. It reads
    /// those files.
    pub fn keep(&mut self, path: &Path, ids: &[String]) -> Result<()> {
        let folder = objects_folder(path);
        for id in ids {
            let file = folder.join(file_of(id));
            let hash = if virtual_fs::exists(&file)? {
                hash_of(&virtual_fs::read_file(&file)?)
            } else {
                // Not forgotten: others are under it.
                NO_FILE
            };
            let known = self.objects.entry(id.clone()).or_insert_with(|| Known {
                hash,
                maybe: None,
                // It gets one when it is saved.
                order: String::new(),
                parent: None,
                lost_parent: None,
                more: Box::default(),
            });
            known.hash = hash;
            known.maybe = None;
        }
        Ok(())
    }

    /// [`Self::keep`] for the header.
    pub fn keep_header(&mut self, path: &Path) -> Result<()> {
        self.header = header_on_disk(path)?;
        self.header_maybe = None;
        Ok(())
    }
}
