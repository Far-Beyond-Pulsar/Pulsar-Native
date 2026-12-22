//! Folder digests, so that only the subtrees that differ are exchanged.

use std::collections::HashMap;

use sha2::{Digest, Sha256};

use super::version::Record;
use super::wire::{DirItem, Writer};
use crate::sync_plan::Hash;

struct Folder {
    /// Sorted by name.
    items: Vec<DirItem>,
    digest: Hash,
}

#[derive(Default)]
pub struct Tree {
    folders: HashMap<String, Folder>,
}

fn name_of(item: &DirItem) -> &str {
    match item {
        DirItem::File { name, .. } | DirItem::Dir { name, .. } => name,
    }
}

/// Over names, contents and version vectors; not sizes or times.
fn digest(items: &[DirItem]) -> Hash {
    let mut hasher = Sha256::new();
    let mut w = Writer::default();
    for item in items {
        w.0.clear();
        match item {
            DirItem::File { name, record } => {
                w.u8(0);
                w.str(name);
                match &record.hash {
                    Some(h) => w.hash(h),
                    None => w.u8(0),
                }
                w.version(&record.version);
            }
            DirItem::Dir { name, digest } => {
                w.u8(1);
                w.str(name);
                w.hash(digest);
            }
        }
        hasher.update(&w.0);
    }
    hasher.finalize().into()
}

fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}

impl Tree {
    pub fn build<'a>(records: impl IntoIterator<Item = (&'a str, &'a Record)>) -> Self {
        let mut pending: HashMap<String, Vec<DirItem>> = HashMap::new();
        pending.entry(String::new()).or_default();
        for (path, record) in records {
            let (folder, name) = split(path);
            // Every ancestor exists, even one that holds only folders.
            let mut up = folder;
            while !up.is_empty() && !pending.contains_key(up) {
                pending.insert(up.to_owned(), Vec::new());
                up = split(up).0;
            }
            let item = DirItem::File {
                name: name.to_owned(),
                record: record.clone(),
            };
            pending.entry(folder.to_owned()).or_default().push(item);
        }
        let mut order: Vec<String> = pending.keys().cloned().collect();
        order.sort_by_key(|p| {
            std::cmp::Reverse(if p.is_empty() {
                0
            } else {
                p.split('/').count()
            })
        });
        let mut folders = HashMap::with_capacity(order.len());
        for path in order {
            let mut items = pending.remove(&path).unwrap_or_default();
            items.sort_by(|a, b| name_of(a).cmp(name_of(b)));
            let digest = digest(&items);
            if !path.is_empty() {
                let (parent, name) = split(&path);
                pending
                    .entry(parent.to_owned())
                    .or_default()
                    .push(DirItem::Dir {
                        name: name.to_owned(),
                        digest,
                    });
            }
            folders.insert(path, Folder { items, digest });
        }
        Self { folders }
    }

    pub fn items(&self, folder: &str) -> &[DirItem] {
        self.folders.get(folder).map_or(&[], |f| &f.items)
    }

    pub fn digest(&self, folder: &str) -> Option<Hash> {
        self.folders.get(folder).map(|f| f.digest)
    }

    /// Every file below `folder`.
    pub fn files(&self, folder: &str, out: &mut Vec<(String, Record)>) {
        for item in self.items(folder) {
            let path = |name: &str| {
                if folder.is_empty() {
                    name.to_owned()
                } else {
                    format!("{folder}/{name}")
                }
            };
            match item {
                DirItem::File { name, record } => out.push((path(name), record.clone())),
                DirItem::Dir { name, .. } => self.files(&path(name), out),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_moves_only_its_own_branch() {
        let record = |v: u8| Record {
            hash: Some([v; 32]),
            ..Record::default()
        };
        let build = |x: u8| {
            let records = [
                ("a/b/one", record(x)),
                ("a/two", record(2)),
                ("c/three", record(3)),
            ];
            Tree::build(records.iter().map(|(p, r)| (*p, r)))
        };
        let (old, new) = (build(1), build(9));
        for moved in ["", "a", "a/b"] {
            assert_ne!(old.digest(moved), new.digest(moved), "{moved}");
        }
        assert_eq!(old.digest("c"), new.digest("c"));
        let mut files = Vec::new();
        new.files("a", &mut files);
        assert_eq!(files.len(), 2);
    }
}
