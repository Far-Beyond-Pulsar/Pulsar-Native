//! A minidump of a native crash (an access violation and the like), written
//! where the next run's crash report picks it up
//! (`engine_fs::crash_reports`). Windows only: elsewhere the report has the
//! log alone. A panic is not a native crash: `panic_log` has it.
//!
//! The crashing thread hands the exception to a thread made at startup, which
//! writes the dump: that thread has a whole stack, even when the crash is a
//! stack overflow.

use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::thread::Thread;
use std::time::Duration;

use windows::core::BOOL;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Diagnostics::Debug::{
    MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules, MiniDumpWriteDump,
    SetUnhandledExceptionFilter, EXCEPTION_POINTERS, MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
};

/// How long the crashing thread waits for the dump before it lets the process
/// end.
const DUMP_WAIT: Duration = Duration::from_secs(30);

/// Lets the next filter run, so the system's own error reporting still does.
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

static EXCEPTION: AtomicPtr<EXCEPTION_POINTERS> = AtomicPtr::new(std::ptr::null_mut());
static CRASHED_THREAD: AtomicU32 = AtomicU32::new(0);
static CLAIMED: AtomicBool = AtomicBool::new(false);
static WRITTEN: AtomicBool = AtomicBool::new(false);
static WRITER: OnceLock<Thread> = OnceLock::new();

/// Write a dump to `path` if this process crashes.
pub(crate) fn install(path: PathBuf) {
    let writer = editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "engine: crash dump writer",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("engine"),
        move || wait_and_write(&path),
    );
    if WRITER.set(writer.thread().clone()).is_err() {
        return;
    }
    // SAFETY: the filter is a function of this executable, which outlives it.
    unsafe { SetUnhandledExceptionFilter(Some(filter)) };
}

fn wait_and_write(path: &Path) {
    let exception = loop {
        let exception = EXCEPTION.load(Ordering::Acquire);
        if !exception.is_null() {
            break exception;
        }
        std::thread::park();
    };
    if let Err(error) = write(path, exception) {
        tracing::error!(target: crate::panic_log::TARGET, "could not write a crash dump: {error}");
    }
    WRITTEN.store(true, Ordering::Release);
}

fn write(path: &Path, exception: *mut EXCEPTION_POINTERS) -> std::io::Result<()> {
    let file = engine_fs::crash_reports::create_dump_file(path)?;
    let information = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: CRASHED_THREAD.load(Ordering::Acquire),
        ExceptionPointers: exception,
        ClientPointers: BOOL(0),
    };
    // SAFETY: the handles are this process's and an open file's, and the
    // exception pointers stay valid while the crashing thread waits in
    // `filter`.
    unsafe {
        MiniDumpWriteDump(
            GetCurrentProcess(),
            GetCurrentProcessId(),
            HANDLE(file.as_raw_handle()),
            MINIDUMP_TYPE(MiniDumpWithThreadInfo.0 | MiniDumpWithUnloadedModules.0),
            Some(&information),
            None,
            None,
        )
    }
    .map_err(std::io::Error::other)
}

/// Runs on the crashing thread: allocate nothing and take no lock here.
unsafe extern "system" fn filter(exception: *const EXCEPTION_POINTERS) -> i32 {
    let Some(writer) = WRITER.get() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    if !CLAIMED.swap(true, Ordering::AcqRel) {
        // SAFETY: returns the calling thread's id and touches nothing.
        CRASHED_THREAD.store(unsafe { GetCurrentThreadId() }, Ordering::Release);
        EXCEPTION.store(exception.cast_mut(), Ordering::Release);
        writer.unpark();
    }
    let mut waited = Duration::ZERO;
    let step = Duration::from_millis(10);
    while !WRITTEN.load(Ordering::Acquire) && waited < DUMP_WAIT {
        std::thread::sleep(step);
        waited += step;
    }
    EXCEPTION_CONTINUE_SEARCH
}
