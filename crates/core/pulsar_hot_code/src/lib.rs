//! Which code a function pointer of the game runs now.
//!
//! A hot patch (`docs/public/docs/engine-dev/building/hot-reload.md`) loads new code beside the old and
//! never unloads or overwrites the old. The engine reaches a game's code
//! through function pointers it stored when the program started: a class's
//! lifecycle table, its reflected methods. Whoever calls such a pointer calls
//! [`current`] of it, which is the newest version of the same function.
//! Everything those functions call is new with them, since a patch holds the
//! whole game crate.
//!
//! In a program that is never patched the table stays empty and [`current`] is
//! one atomic load.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicPtr, Ordering};
use std::sync::{Mutex, PoisonError};

use pulsar_reflection::methods::ReflectedMethod;
use pulsar_scenedb::component_methods::{ComponentMethod, WorldMethod};

/// Old address to new address, of functions.
pub type Redirections = HashMap<usize, usize>;

/// Replaced whole by each patch, and leaked: another thread may be reading it.
static CURRENT: AtomicPtr<Redirections> = AtomicPtr::new(std::ptr::null_mut());

fn redirections() -> Option<&'static Redirections> {
    // SAFETY: null, or a table `install` leaked.
    unsafe { CURRENT.load(Ordering::Acquire).as_ref() }
}

/// Run the functions of `table` in place of the ones they replace, from now on.
/// It replaces the table before it: its keys are addresses of the program as it
/// started, not of an earlier patch.
///
/// # Safety
/// Each value must be the address of a function with the signature of the
/// function at its key, in code that stays loaded.
pub unsafe fn install(table: Redirections) {
    CURRENT.store(Box::into_raw(Box::new(table)), Ordering::Release);
}

/// Whether anything was patched.
pub fn is_patched() -> bool {
    redirections().is_some()
}

/// The newest version of `function`, a function pointer.
#[inline]
pub fn current<F: Copy>(function: F) -> F {
    const {
        assert!(
            size_of::<F>() == size_of::<fn()>(),
            "`current` takes a function pointer"
        );
    }
    match redirections() {
        Some(table) => redirected(table, function),
        None => function,
    }
}

fn redirected<F: Copy>(table: &Redirections, function: F) -> F {
    // SAFETY: both have the size of an address (`current`), and a value that is
    // in the table is the address of a function (`install`), whose newer
    // version has the same signature.
    unsafe {
        let address: usize = std::mem::transmute_copy(&function);
        match table.get(&address) {
            Some(newer) => std::mem::transmute_copy(newer),
            None => function,
        }
    }
}

/// `method` calling the newest version of its code. A linked script keeps the
/// method it resolved when it was linked, so this is asked at every call.
#[inline]
pub fn current_method(method: ComponentMethod) -> ComponentMethod {
    if is_patched() {
        patched_method(method)
    } else {
        method
    }
}

fn patched_method(method: ComponentMethod) -> ComponentMethod {
    // A method is a static entry of a registry, so its newer version has to be
    // one too: one is made, and leaked, per method and patch it is called in.
    static MADE: Mutex<BTreeMap<(usize, usize), ComponentMethod>> = Mutex::new(BTreeMap::new());

    let (old, new) = match method {
        ComponentMethod::Reflected(m) => (m.invoke as usize, current(m.invoke) as usize),
        ComponentMethod::World(m) => (m.invoke as usize, current(m.invoke) as usize),
    };
    if old == new {
        return method;
    }
    let entry = match method {
        ComponentMethod::Reflected(m) => std::ptr::from_ref(m) as usize,
        ComponentMethod::World(m) => std::ptr::from_ref(m) as usize,
    };
    let mut made = MADE.lock().unwrap_or_else(PoisonError::into_inner);
    *made.entry((entry, new)).or_insert_with(|| match method {
        ComponentMethod::Reflected(m) => {
            ComponentMethod::Reflected(Box::leak(Box::new(ReflectedMethod {
                info: m.info,
                receiver: m.receiver,
                invoke: current(m.invoke),
            })))
        }
        ComponentMethod::World(m) => ComponentMethod::World(Box::leak(Box::new(WorldMethod {
            info: m.info,
            invoke: current(m.invoke),
        }))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn old(value: &mut u32) {
        *value += 1;
    }

    fn new(value: &mut u32) {
        *value += 10;
    }

    fn other(value: &mut u32) {
        *value += 100;
    }

    fn run(function: fn(&mut u32)) -> u32 {
        let mut value = 0;
        current(function)(&mut value);
        value
    }

    /// One test: the table is the process's.
    #[test]
    fn a_patched_function_runs_its_newest_version_and_the_others_their_own() {
        assert!(!is_patched());
        assert_eq!(run(old), 1);

        let table =
            Redirections::from([(old as fn(&mut u32) as usize, new as fn(&mut u32) as usize)]);
        // SAFETY: both are functions of this test with one signature.
        unsafe { install(table) };
        assert!(is_patched());
        assert_eq!(run(old), 10);
        assert_eq!(run(other), 100);

        // The next patch replaces the table, and redirects the same old code.
        let table =
            Redirections::from([(old as fn(&mut u32) as usize, other as fn(&mut u32) as usize)]);
        // SAFETY: as above.
        unsafe { install(table) };
        assert_eq!(run(old), 100);
    }
}
