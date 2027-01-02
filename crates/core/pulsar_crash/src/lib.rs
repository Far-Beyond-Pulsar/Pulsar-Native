//! Where a program was when it crashed, for a report that holds nothing else.
//!
//! A native crash (an access violation, a segmentation fault, an abort) ends a
//! program without a word. [`watch`] catches it and hands it to a thread the
//! host started for that ([`Watch::wait`]): that thread has a whole stack and
//! may write files, which the one that crashed may not. When the host is done
//! ([`Crash::end`]) the program ends as it would have.
//!
//! A [`Stack`] is a list of modules and offsets (`game.exe+0x1a2b3c`). Whoever
//! has the module's debug symbols turns it into functions and lines; to anyone
//! else it says nothing. It holds no memory and no folder names, which a
//! memory dump would.
//!
//! [`program`] and [`Stack::modules`] say which build each module is, so that its
//! symbols can be found among those of all versions.
//!
//! What it does not catch: a process that is killed, and on Windows those
//! failures that skip every handler of the process (`abort`, a damaged heap).
//!
//! On other systems (browsers, phones) nothing is caught and stacks are empty.

#[cfg(any(windows, target_os = "linux", target_os = "macos", test))]
mod build;
mod stack;

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
#[path = "other.rs"]
mod system;

pub use stack::{MAX_FRAMES, Stack};

/// A crash that was caught. The thread that crashed waits until this is ended
/// or dropped.
#[derive(Debug)]
pub struct Crash {
    /// What went wrong, in English: `access violation (0xC0000005) reading 0x0`.
    pub what: String,
    /// The name of the thread it happened on, when it has one.
    pub thread: Option<String>,
    pub stack: Stack,
}

impl Crash {
    /// Write a minidump of the program to `file`. It holds what was on every
    /// thread's stack, names and paths included, so it is for a developer's
    /// own crash and never part of what a player is asked to send.
    #[cfg(windows)]
    pub fn write_dump(&self, file: &std::fs::File) -> std::io::Result<()> {
        system::write_dump(file)
    }

    /// Let the program end.
    pub fn end(self) {}
}

impl Drop for Crash {
    fn drop(&mut self) {
        system::let_it_end();
    }
}

/// A program or library, as a report names it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Module {
    /// Its file's name, without the folder.
    pub name: String,
    /// The id that its linker gave this build, which its debug symbols have
    /// too. `None` when it was linked without one.
    pub build: Option<String>,
}

impl Module {
    /// Its build as a report writes it.
    #[must_use]
    pub fn build_name(&self) -> &str {
        self.build.as_deref().unwrap_or("unknown")
    }
}

/// The program that runs. `None` where a stack is empty too.
#[must_use]
pub fn program() -> Option<Module> {
    system::program()
}

/// The system this runs on and its version, without the computer's name:
/// `Windows 10.0.26100`.
#[must_use]
pub fn system_name() -> String {
    system::name()
}

/// Ask the person at the computer a yes or no question in a window of the
/// system's own, and wait for the answer. `None` where there is none to show.
#[must_use]
pub fn ask(title: &str, question: &str) -> Option<bool> {
    system::ask(title, question)
}

/// Tell the person at the computer something in a window of the system's own,
/// and wait until they have read it. False where there is none to show; it is
/// printed too.
#[expect(
    clippy::print_stderr,
    reason = "where there is no window, the terminal is all that is left"
)]
pub fn tell(title: &str, text: &str) -> bool {
    eprintln!("{title}\n\n{text}");
    system::show_message(title, text)
}

/// Crashes are caught while the program runs: see [`watch`].
#[derive(Debug)]
pub struct Watch(());

impl Watch {
    /// Wait for the program to crash. Call this on a thread of its own, which
    /// is not kept from ending with the program.
    pub fn wait(self) -> Crash {
        system::wait()
    }
}

/// Catch crashes of this process from here on. `None` when they already are,
/// or cannot be on this system.
///
/// Until [`Watch::wait`] is called, a crash goes on as if it were not watched.
pub fn watch() -> Option<Watch> {
    static WATCHED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if WATCHED.swap(true, std::sync::atomic::Ordering::AcqRel) {
        return None;
    }
    system::install().then_some(Watch(()))
}
