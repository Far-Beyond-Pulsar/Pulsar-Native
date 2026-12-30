//! Answers about asset files read ahead on a worker, for the thread that uses
//! them.
//!
//! Loading a level asks the disk about the assets its components name, on the
//! thread that writes the world. Its loader thread asks first: it runs the same
//! code [`during`](ReadAhead::during) a [`ReadAhead`], which keeps what
//! [`remembered`] found, and the thread that brings the level in runs it
//! `during` the same one and finds the answers there.
//!
//! The table lasts as long as the level being brought in. Outside `during`,
//! and for what was not read ahead or was not found, [`remembered`] asks the
//! disk as if this module were not there, so an asset that arrives late or
//! cannot be read is handled where it always was. A change of the asset links
//! ([`asset_link_generation`](crate::asset_link_generation)) empties it.

use std::any::Any;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

type Answer = Arc<dyn Any + Send + Sync>;

#[derive(Default)]
struct Table {
    generation: u64,
    answers: HashMap<(&'static str, PathBuf), Answer>,
}

thread_local! {
    static CURRENT: RefCell<Option<ReadAhead>> = const { RefCell::new(None) };
}

/// The answers of one level load. Clones share them.
#[derive(Clone, Default)]
pub struct ReadAhead(Arc<Mutex<Table>>);

impl ReadAhead {
    /// Run `work` with these answers: what it [`remember`]s is kept here, and
    /// what is here already it does not ask for again. On this thread only; a
    /// worker it hands work to calls this itself.
    pub fn during<R>(&self, work: impl FnOnce() -> R) -> R {
        /// Puts back what was current, also when `work` panics.
        struct Back(Option<ReadAhead>);
        impl Drop for Back {
            fn drop(&mut self) {
                let previous = self.0.take();
                CURRENT.with(|current| *current.borrow_mut() = previous);
            }
        }
        let _back = Back(CURRENT.with(|current| current.borrow_mut().replace(self.clone())));
        work()
    }

    fn table(&self) -> std::sync::MutexGuard<'_, Table> {
        let mut table = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let generation = crate::asset_link_generation();
        if table.generation != generation {
            table.generation = generation;
            table.answers.clear();
        }
        table
    }
}

fn current() -> Option<ReadAhead> {
    CURRENT.with(|current| current.borrow().clone())
}

/// What `find` says about `file` (`what` tells the questions about one file
/// apart). `None` is not kept: the next call asks again.
pub fn remembered<T: Clone + Send + Sync + 'static>(
    what: &'static str,
    file: &Path,
    find: impl FnOnce() -> Option<T>,
) -> Option<T> {
    let Some(ahead) = current() else {
        return find();
    };
    let key = (what, file.to_path_buf());
    let kept = ahead.table().answers.get(&key).cloned();
    if let Some(answer) = kept.as_ref().and_then(|it| it.downcast_ref::<T>()) {
        return Some(answer.clone());
    }
    let answer = find()?;
    ahead.table().answers.insert(key, Arc::new(answer.clone()));
    Some(answer)
}

/// Keep an answer that was come by another way. Nothing outside
/// [`during`](ReadAhead::during).
pub fn remember<T: Send + Sync + 'static>(what: &'static str, file: &Path, answer: T) {
    if let Some(ahead) = current() {
        ahead
            .table()
            .answers
            .insert((what, file.to_path_buf()), Arc::new(answer));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_read_ahead_is_not_asked_again_and_a_failure_is() {
        let ahead = ReadAhead::default();
        let file = Path::new("a");
        ahead.during(|| {
            assert_eq!(remembered("test", file, || None::<u8>), None);
            assert_eq!(remembered("test", file, || Some(1u8)), Some(1));
        });
        ahead.during(|| assert_eq!(remembered("test", file, || Some(2u8)), Some(1)));
        // Outside, the disk is asked.
        assert_eq!(remembered("test", file, || Some(3u8)), Some(3));
    }
}
