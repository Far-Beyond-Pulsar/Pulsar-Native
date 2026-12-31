//! What the file list shows, made once for a folder and its filters. The list
//! is drawn again for every scroll, hover and blink of the caret, and a folder
//! can hold ten thousand files: filtering and sorting it each time is what a
//! frame would mostly do.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::PathBuf;
use std::rc::Rc;

use super::git_integration::DeletedFileEntry;
use super::state::HiddenFiles;
use super::types::{FileItem, SortBy, SortOrder};
use crate::components::FileManagerDrawer;

/// Everything the shown items follow from. What is shared is compared by its
/// place in memory: whoever changes it makes a new one.
#[derive(Clone)]
struct MadeFrom {
    listing: Rc<[FileItem]>,
    /// The enabled plugins say which files are hidden.
    plugins: u64,
    show_hidden: bool,
    type_filter: Option<String>,
    query: String,
    sort_by: SortBy,
    order: SortOrder,
    /// The deleted files, and the project they were in, while they are shown.
    deleted: Option<(Rc<[DeletedFileEntry]>, Option<PathBuf>)>,
}

impl MadeFrom {
    fn is_that_of(&self, drawer: &FileManagerDrawer, listing: &Rc<[FileItem]>) -> bool {
        let same_deleted = match &self.deleted {
            Some((deleted, project)) => {
                drawer.show_deleted_files
                    && Rc::ptr_eq(deleted, &drawer.deleted_files)
                    && *project == drawer.project_path
            }
            None => !drawer.show_deleted_files,
        };
        same_deleted
            && Rc::ptr_eq(&self.listing, listing)
            && self.plugins == pulsar_plugins::generation()
            && self.show_hidden == drawer.show_hidden_files
            && self.type_filter == drawer.type_filter
            && self.query == drawer.file_filter_query
            && self.sort_by == drawer.sort_by
            && self.order == drawer.sort_order
    }

    fn items(&self) -> Rc<[FileItem]> {
        let hidden = HiddenFiles::current();
        let query = self.query.to_lowercase();
        let shown = |item: &&FileItem| {
            let of_the_type = |kind| item.is_folder || item.display_name() == kind;
            (self.show_hidden || !hidden.contains(&item.name, item.is_folder))
                && self.type_filter.as_deref().is_none_or(of_the_type)
                && (query.is_empty() || item.name.to_lowercase().contains(&query))
        };
        let mut items: Vec<FileItem> = self.listing.iter().filter(shown).cloned().collect();
        match self.sort_by {
            SortBy::Name => sort(&mut items, self.order, |item| item.name.to_lowercase()),
            SortBy::Modified => sort(&mut items, self.order, |item| item.modified),
            SortBy::Size => sort(&mut items, self.order, |item| item.size),
            SortBy::Type => sort(&mut items, self.order, |item| {
                item.display_name().to_owned()
            }),
        }
        items.sort_by_key(|item| !item.is_folder);
        if let Some((deleted, project)) = &self.deleted {
            items.extend(deleted.iter().map(|entry| ghost(entry, project.as_deref())));
        }
        items.into()
    }
}

/// Equal items keep the order of the listing, either way.
fn sort<K: Ord>(items: &mut [FileItem], order: SortOrder, key: impl Fn(&FileItem) -> K) {
    match order {
        SortOrder::Ascending => items.sort_by_cached_key(key),
        SortOrder::Descending => items.sort_by_cached_key(|item| Reverse(key(item))),
    }
}

/// The row of a file that a commit deleted.
fn ghost(entry: &DeletedFileEntry, project: Option<&std::path::Path>) -> FileItem {
    let full_path = project.map_or_else(|| entry.path.clone(), |p| p.join(&entry.path));
    let name = full_path.file_name().and_then(|name| name.to_str());
    FileItem {
        path: entry.path.clone(),
        name: name.unwrap_or("").to_owned(),
        file_type_def: None,
        is_folder: false,
        class_language: None,
        size: 0,
        modified: None,
        is_ghost: true,
        restore_commit: Some(entry.commit_hash.clone()),
        read_only_mount: None,
    }
}

/// The items and the file types made last, with what they were made from.
#[derive(Default)]
pub(crate) struct ShownItems {
    items: Option<(MadeFrom, Rc<[FileItem]>)>,
    types: Option<(Rc<[FileItem]>, BTreeSet<String>)>,
}

impl FileManagerDrawer {
    /// The items of the selected folder in the order they are shown.
    pub fn get_filtered_items(&mut self) -> Rc<[FileItem]> {
        let Some(folder) = self.selected_folder.as_deref() else {
            return Rc::default();
        };
        let listing = self.cached_items_for_folder(folder);
        if let Some((from, items)) = &self.shown_items.items {
            if from.is_that_of(self, &listing) {
                return items.clone();
            }
        }
        let from = MadeFrom {
            listing,
            plugins: pulsar_plugins::generation(),
            show_hidden: self.show_hidden_files,
            type_filter: self.type_filter.clone(),
            query: self.file_filter_query.clone(),
            sort_by: self.sort_by,
            order: self.sort_order,
            deleted: self
                .show_deleted_files
                .then(|| (self.deleted_files.clone(), self.project_path.clone())),
        };
        let items = from.items();
        self.shown_items.items = Some((from, items.clone()));
        items
    }

    /// The file types the type filter can offer: those of the files in the
    /// selected folder, and the one already chosen.
    pub(crate) fn shown_types(&mut self) -> Vec<String> {
        let Some(folder) = self.selected_folder.as_deref() else {
            return Vec::new();
        };
        let listing = self.cached_items_for_folder(folder);
        let made = self.shown_items.types.take();
        let (listing, types) = made
            .filter(|(from, _)| Rc::ptr_eq(from, &listing))
            .unwrap_or_else(|| {
                let files = listing.iter().filter(|item| !item.is_folder);
                let types = files.map(|item| item.display_name().to_owned()).collect();
                (listing, types)
            });
        let mut offered = types.clone();
        offered.extend(self.type_filter.clone());
        self.shown_items.types = Some((listing, types));
        offered.into_iter().collect()
    }
}
