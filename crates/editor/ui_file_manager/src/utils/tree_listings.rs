//! The folder listings a content tree shows, read off the UI thread.
//!
//! Asking for a listing never reads anything: it returns what was last read
//! and notes the folder when that is missing or outdated. The owner then reads
//! the noted folders in one task ([`TreeListings::start_load`]). An outdated
//! listing stays on screen until its new one arrives.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crate::utils::types::FileItem;

struct Listing {
    items: Rc<Vec<FileItem>>,
    /// The generation it was read at.
    generation: u64,
}

#[derive(Default)]
pub(crate) struct TreeListings {
    listings: HashMap<PathBuf, Listing>,
    /// Folders asked for that are missing or outdated.
    wanted: RefCell<HashSet<PathBuf>>,
    /// Bumped when the files on disk may have changed.
    generation: u64,
    /// The running read; dropping it skips its result.
    load: Option<gpui::Task<()>>,
}

impl TreeListings {
    /// Every listing read so far is outdated.
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The listing of `folder` as last read, noting it if it needs reading.
    pub fn get(&self, folder: &Path) -> Rc<Vec<FileItem>> {
        let listing = self.listings.get(folder);
        if listing.is_none_or(|listing| listing.generation != self.generation) {
            self.wanted.borrow_mut().insert(folder.to_path_buf());
        }
        listing
            .map(|listing| listing.items.clone())
            .unwrap_or_default()
    }

    pub fn pending(&self) -> bool {
        self.load.is_some() || !self.wanted.borrow().is_empty()
    }

    /// The folders to read now: `None` while a read runs or with nothing
    /// to read. The caller reads them and calls [`Self::loading`].
    pub fn start_load(&mut self) -> Option<Vec<PathBuf>> {
        if self.load.is_some() {
            return None;
        }
        let generation = self.generation;
        let listings = &self.listings;
        let folders: Vec<PathBuf> = self
            .wanted
            .get_mut()
            .drain()
            .filter(|folder| {
                listings
                    .get(folder)
                    .is_none_or(|listing| listing.generation != generation)
            })
            .collect();
        (!folders.is_empty()).then_some(folders)
    }

    pub fn loading(&mut self, task: gpui::Task<()>) {
        self.load = Some(task);
    }

    /// Keep what was read at `generation`. Returns whether any listing differs
    /// from what [`Self::get`] returned before.
    pub fn finish_load(&mut self, generation: u64, read: Vec<(PathBuf, Vec<FileItem>)>) -> bool {
        self.load = None;
        let mut changed = false;
        for (folder, items) in read {
            let before = self
                .listings
                .get(&folder)
                .map_or(&[][..], |listing| listing.items.as_slice());
            changed |= !shows_the_same(before, &items);
            self.listings.insert(
                folder,
                Listing {
                    items: Rc::new(items),
                    generation,
                },
            );
        }
        changed
    }
}

/// Whether two listings draw the same rows.
fn shows_the_same(a: &[FileItem], b: &[FileItem]) -> bool {
    let extension = |item: &FileItem| item.file_type_def.as_ref().map(|d| d.extension.clone());
    a.len() == b.len()
        && a.iter().zip(b).all(|(a, b)| {
            a.path == b.path
                && a.name == b.name
                && a.class_language == b.class_language
                && extension(a) == extension(b)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str) -> FileItem {
        FileItem {
            path: path.into(),
            name: path.into(),
            file_type_def: None,
            is_folder: false,
            class_language: None,
            size: 0,
            modified: None,
            is_ghost: false,
            restore_commit: None,
            read_only_mount: None,
        }
    }

    #[test]
    fn a_listing_is_asked_for_once_and_stays_until_its_new_one_arrives() {
        let mut listings = TreeListings::default();
        let folder = Path::new("/p/a");
        assert!(listings.get(folder).is_empty());
        assert!(listings.pending());
        assert_eq!(listings.start_load(), Some(vec![folder.to_path_buf()]));
        assert!(listings.finish_load(0, vec![(folder.into(), vec![item("x")])]));
        assert_eq!(listings.get(folder).len(), 1);
        assert!(!listings.pending());

        listings.invalidate();
        assert_eq!(listings.get(folder).len(), 1, "the old listing stays");
        assert_eq!(listings.start_load(), Some(vec![folder.to_path_buf()]));
        assert!(
            !listings.finish_load(1, vec![(folder.into(), vec![item("x")])]),
            "nothing to redraw"
        );
        assert_eq!(listings.start_load(), None);
        assert!(!listings.pending());
    }
}
