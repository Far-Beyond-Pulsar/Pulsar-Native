//! Panics the program goes on after, told to whoever keeps reports of them.

use std::any::Any;

/// The `tracing` target of [`report_survived_panic`]. The editor's log writes
/// it whatever `RUST_LOG` says and saves a report of each.
pub const SURVIVED_PANIC: &str = "survived_panic";

/// Say that something panicked and the program goes on: `what` names, in one
/// English line, what failed and what became of it. Only for one that was
/// caught where nothing it left behind is used any more.
///
/// It goes through `tracing`, whose subscriber a plugin library shares with
/// the editor: a `static` of this crate is another one in each library.
pub fn report_survived_panic(what: &str) {
    tracing::error!(target: SURVIVED_PANIC, "{what}");
}

/// What a panic said.
pub fn panic_message(payload: &(dyn Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "non-string panic payload".to_owned())
}
