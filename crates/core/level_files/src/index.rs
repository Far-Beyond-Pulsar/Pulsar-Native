//! What the objects of a split level are, loaded or not.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use anyhow::Result;
use engine_fs::virtual_fs;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};

use crate::object::{file_of, object_files, read_head};
use crate::{journal, objects_folder, Descriptor, Problem};

/// The [`Descriptor`] of every object of a split level, read from the heads of
/// its files.
#[derive(Debug, Default)]
pub struct Index {
    folder: PathBuf,
    objects: BTreeMap<String, Descriptor>,
    /// By file, in the folder of objects.
    files: HashMap<String, Head>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Head {
    stamp: (u64, u128),
    id: String,
}

/// What a later [`Index::open`] need not read again.
#[derive(Default, Serialize, Deserialize)]
struct Cache {
    /// Of another version nothing is taken.
    version: u32,
    files: HashMap<String, (Head, Descriptor)>,
}

const CACHE_VERSION: u32 = 2;

impl Index {
    /// The objects of the split level `level`. With a `cache`, only files that
    /// changed since it was written are read; it may be deleted at any time.
    /// Like [`crate::read`] it may finish a save or wait for one: not for the UI
    /// thread.
    pub fn open(level: &Path, cache: Option<&Path>) -> Result<(Self, Vec<Problem>)> {
        journal::recover(level)?;
        let folder = objects_folder(level);
        let cached = cache.and_then(|cache| virtual_fs::read_file(cache).ok());
        let cached = cached.and_then(|bytes| serde_json::from_slice::<Cache>(&bytes).ok());
        let cached = cached.filter(|cache| cache.version == CACHE_VERSION);
        let cached = cached.unwrap_or_default().files;

        let files = object_files(&folder)?.into_par_iter().map(|file| {
            let key = key_of(&folder, &file);
            let stamp = stamp(&file);
            let known = cached
                .get(&key)
                .filter(|(head, _)| Some(head.stamp) == stamp);
            let head = match known {
                Some((_, descriptor)) => Ok(descriptor.clone()),
                None => read_head(&file),
            };
            (file, key, stamp, head, known.is_some())
        });
        let files: Vec<_> = files.collect();

        let mut index = Self {
            folder,
            ..Self::default()
        };
        let mut problems = Vec::new();
        let mut same = files.len() == cached.len();
        for (file, key, stamp, head, known) in files {
            same &= known;
            match head {
                Ok(head) => problems.extend(index.put(file, key, stamp, head)),
                Err(error) => problems.push(Problem::Unreadable {
                    file,
                    error: format!("{error:#}"),
                }),
            }
        }
        if let (Some(cache), false) = (cache, same) {
            // Only the next open is slower without it.
            let _ = index.write_cache(cache);
        }
        Ok((index, problems))
    }

    fn put(
        &mut self,
        file: PathBuf,
        key: String,
        stamp: Option<(u64, u128)>,
        head: Descriptor,
    ) -> Option<Problem> {
        if key != file_of(&head.id) {
            let id = head.id;
            return Some(Problem::Duplicate { file, id });
        }
        let id = head.id.clone();
        let stamp = stamp.unwrap_or_default();
        self.objects.insert(id.clone(), head);
        self.files.insert(key, Head { stamp, id });
        None
    }

    fn write_cache(&self, cache: &Path) -> Result<()> {
        let files = self.files.iter().filter_map(|(key, head)| {
            let descriptor = self.objects.get(&head.id)?.clone();
            Some((key.clone(), (head.clone(), descriptor)))
        });
        let content = Cache {
            version: CACHE_VERSION,
            files: files.collect(),
        };
        if let Some(folder) = cache.parent() {
            virtual_fs::create_dir_all(folder)?;
        }
        virtual_fs::write_file_atomically(cache, &serde_json::to_vec(&content)?)
    }

    /// `file` changed on the disk, came or went: only it is read again.
    /// `false` when it is not a file of this level or nothing is different.
    pub fn refresh(&mut self, file: &Path) -> Result<bool> {
        let key = key_of(&self.folder, file);
        if !file.starts_with(&self.folder) || !key.ends_with(".object") {
            return Ok(false);
        }
        let before = self.files.remove(&key);
        let before = before.and_then(|head| self.objects.remove(&head.id));
        if !virtual_fs::exists(file)? {
            return Ok(before.is_some());
        }
        let stamp = stamp(file);
        let head = read_head(file)?;
        let same = before.as_ref() == Some(&head);
        self.put(file.to_owned(), key, stamp, head);
        Ok(!same)
    }

    /// `descriptor` is what its object is now, saved or not.
    pub fn set(&mut self, descriptor: Descriptor) {
        self.objects.insert(descriptor.id.clone(), descriptor);
    }

    /// The object is deleted, saved or not.
    pub fn remove(&mut self, id: &str) -> Option<Descriptor> {
        self.objects.remove(id)
    }

    /// The object `id`, open or not; `None` when the level has none.
    pub fn get(&self, id: &str) -> Option<&Descriptor> {
        self.objects.get(id)
    }

    /// The size and time of each object's file.
    pub(crate) fn stamps(&self) -> impl Iterator<Item = (String, (u64, u128))> + '_ {
        let files = self.files.values();
        files.map(|head| (head.id.clone(), head.stamp))
    }

    /// Every object, by id.
    pub fn iter(&self) -> impl Iterator<Item = &Descriptor> {
        self.objects.values()
    }

    /// How many objects the level has, open or not.
    pub fn len(&self) -> usize {
        self.objects.len()
    }

    /// Whether the level has no objects.
    pub fn is_empty(&self) -> bool {
        self.objects.is_empty()
    }

    /// The objects under `parent` (of the level itself: `None`), in order.
    pub fn children(&self, parent: Option<&str>) -> Vec<&Descriptor> {
        let all = self.objects.values();
        let mut children: Vec<_> = all.filter(|it| it.parent.as_deref() == parent).collect();
        children.sort_by_key(|it| (&it.order, &it.id));
        children
    }

    /// The objects whose data names `id`.
    pub fn who_names<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Descriptor> {
        let all = self.objects.values();
        all.filter(move |it| it.names.iter().any(|name| name == id))
    }
}

fn key_of(folder: &Path, file: &Path) -> String {
    let key = file.strip_prefix(folder).unwrap_or(file);
    key.to_string_lossy().replace('\\', "/")
}

/// Its size and when it was written; `None` when the disk does not say it
/// precisely enough to tell two writes apart.
pub(crate) fn stamp(file: &Path) -> Option<(u64, u128)> {
    let metadata = virtual_fs::metadata(file).ok()?;
    Some((metadata.size, metadata.modified_ns?))
}
