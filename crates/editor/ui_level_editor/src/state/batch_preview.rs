//! Edits to many objects that are held until the user applies them.

use std::any::Any;
use std::sync::Arc;

use parking_lot::Mutex;

/// One property of every selected object, and the value it would get.
#[derive(Clone)]
pub(crate) struct HeldEdit {
    /// The objects and, on each, the component's index.
    pub targets: Vec<(String, usize)>,
    pub class_name: String,
    pub prop_name: String,
    /// The property's name as the panel writes it.
    pub display_name: String,
    pub value: Arc<Mutex<Box<dyn Any + Send>>>,
}

/// Whether edits to a shared selection wait for the user, and those that do.
#[derive(Clone, Default)]
pub(crate) struct BatchPreview {
    pub on: bool,
    /// The selection the held edits were made for.
    selection: Vec<String>,
    edits: Vec<HeldEdit>,
}

impl BatchPreview {
    /// Hold `edit`, made with `selection`. It takes the place of an edit held
    /// for the same property; edits held for another selection are dropped.
    pub fn hold(&mut self, selection: Vec<String>, edit: HeldEdit) {
        if self.selection != selection {
            self.selection = selection;
            self.edits.clear();
        }
        let same = self.edits.iter_mut().find(|held| {
            held.class_name == edit.class_name
                && held.prop_name == edit.prop_name
                && held.targets == edit.targets
        });
        match same {
            Some(held) => *held = edit,
            None => self.edits.push(edit),
        }
    }

    /// The edits held for `selection`.
    pub fn held(&self, selection: &[String]) -> &[HeldEdit] {
        if self.on && self.selection == selection {
            &self.edits
        } else {
            &[]
        }
    }

    pub fn take(&mut self) -> Vec<HeldEdit> {
        std::mem::take(&mut self.edits)
    }

    /// Drop the held edit of one property.
    pub fn forget(&mut self, class_name: &str, prop_name: &str) {
        self.edits
            .retain(|held| held.class_name != class_name || held.prop_name != prop_name);
    }
}
