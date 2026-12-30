//! The last panics of the game, for the report of the one that ended it.
//!
//! Many panics are caught (a plugin's frame, work on a lost graphics device)
//! and the game goes on, so a panic alone is no crash. All are remembered, and
//! whoever finds that the game cannot go on asks for the one it ended with.

use std::any::Any;
use std::collections::VecDeque;
use std::panic::PanicHookInfo;
use std::sync::{Mutex, Once, PoisonError};

use pulsar_crash::Stack;

const REMEMBERED: usize = 8;

/// What a panic says when the program ends right after it.
const LAST_WORDS: [&str; 2] = [
    "panic in a function that cannot unwind",
    "panic in a destructor during cleanup",
];

static PANICS: Mutex<VecDeque<Panicked>> = Mutex::new(VecDeque::new());

#[derive(Clone, Debug)]
pub(super) struct Panicked {
    pub thread: Option<String>,
    pub message: String,
    /// The source file and line.
    pub place: String,
    pub stack: Stack,
}

/// Remember and log every panic from here on, after what was done with them
/// before. `on_last` is called for one that nothing can catch.
pub(super) fn watch(on_last: fn(&Panicked)) {
    static WATCHED: Once = Once::new();
    WATCHED.call_once(|| {
        let before = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            before(info);
            let panicked = remember(info);
            if LAST_WORDS.contains(&panicked.message.as_str()) {
                // The one before it on this thread says why.
                let why = last_of(panicked.thread.as_deref()).unwrap_or(panicked);
                on_last(&why);
            }
        }));
    });
}

fn remember(info: &PanicHookInfo<'_>) -> Panicked {
    let panicked = Panicked {
        thread: std::thread::current().name().map(str::to_owned),
        message: message(info.payload()),
        place: info.location().map(ToString::to_string).unwrap_or_default(),
        stack: Stack::here(),
    };
    tracing::error!(
        target: "panic",
        thread = panicked.thread.as_deref().unwrap_or("-"),
        "{} at {}",
        panicked.message,
        panicked.place
    );
    let mut panics = PANICS.lock().unwrap_or_else(PoisonError::into_inner);
    if panics.len() == REMEMBERED {
        panics.pop_front();
    }
    panics.push_back(panicked.clone());
    panicked
}

fn last_of(thread: Option<&str>) -> Option<Panicked> {
    let panics = PANICS.lock().unwrap_or_else(PoisonError::into_inner);
    let mut of_thread = panics.iter().rev().filter(|one| {
        one.thread.as_deref() == thread && !LAST_WORDS.contains(&one.message.as_str())
    });
    of_thread.next().cloned()
}

/// The panic that `payload` was caught from. One passed on from another thread
/// has the same message; without one, it was raised with no hook called.
pub(super) fn of_payload(payload: &(dyn Any + Send)) -> Panicked {
    let message = message(payload);
    let panics = PANICS.lock().unwrap_or_else(PoisonError::into_inner);
    let same = panics.iter().rev().find(|one| one.message == message);
    same.cloned().unwrap_or(Panicked {
        thread: None,
        message,
        place: String::new(),
        stack: Stack::default(),
    })
}

fn message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| (*text).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "no message".to_owned())
}
