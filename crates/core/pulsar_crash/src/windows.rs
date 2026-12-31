//! Windows: the process's filter for exceptions nothing handled.
//!
//! The filter runs on the thread that crashed, perhaps with no stack left. It
//! only wakes the watching thread and waits: that one reads the other's stack
//! out of the exception's registers.

use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicUsize, Ordering};
use std::thread::Thread;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, HMODULE, LocalFree};
use windows::Win32::System::Diagnostics::Debug::{
    CONTEXT, EXCEPTION_POINTERS, EXCEPTION_RECORD, MINIDUMP_EXCEPTION_INFORMATION, MINIDUMP_TYPE,
    MiniDumpWithThreadInfo, MiniDumpWithUnloadedModules, MiniDumpWriteDump,
    SetUnhandledExceptionFilter,
};
use windows::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
};
use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId, GetCurrentThreadStackLimits,
    GetThreadDescription, OpenThread, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    IDYES, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_TOPMOST, MB_YESNO, MessageBoxW,
};
use windows::core::{BOOL, HSTRING, PCWSTR};

use crate::{Crash, Stack};

/// How long the thread that crashed waits before it lets the process end.
const WAIT: Duration = Duration::from_secs(30);
const STEP: Duration = Duration::from_millis(5);

/// Go on to the next handler, so that the system's own error reporting runs.
const EXCEPTION_CONTINUE_SEARCH: i32 = 0;

static EXCEPTION: AtomicPtr<EXCEPTION_POINTERS> = AtomicPtr::new(std::ptr::null_mut());
static CRASHED: AtomicU32 = AtomicU32::new(0);
/// The ends of the crashed thread's stack.
static STACK: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
static CLAIMED: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
/// The thread that waits, and its id.
static WATCHER: OnceLock<(Thread, u32)> = OnceLock::new();

pub(crate) fn install() -> bool {
    // SAFETY: the filter is a function of this module, which stays loaded.
    unsafe { SetUnhandledExceptionFilter(Some(filter)) };
    true
}

pub(crate) fn wait() -> Crash {
    // SAFETY: returns the calling thread's id and touches nothing.
    let id = unsafe { GetCurrentThreadId() };
    let _ = WATCHER.set((std::thread::current(), id));
    let exception = loop {
        let exception = EXCEPTION.load(Ordering::Acquire);
        if !exception.is_null() {
            break exception;
        }
        std::thread::park();
    };
    // SAFETY: the pointers lead to the crashed thread's stack, which stays as
    // it is while that thread waits in `filter`.
    let (record, context) = unsafe {
        let pointers = &*exception;
        (&*pointers.ExceptionRecord, &*pointers.ContextRecord)
    };
    let ends = STACK.each_ref().map(|end| end.load(Ordering::Acquire));
    Crash {
        what: describe(record),
        stack: walk(context, ends),
        thread: thread_name(CRASHED.load(Ordering::Acquire)),
    }
}

/// Call this before [`let_it_end`]: the exception is on the crashed thread's
/// stack.
pub(crate) fn write_dump(file: &File) -> std::io::Result<()> {
    let information = MINIDUMP_EXCEPTION_INFORMATION {
        ThreadId: CRASHED.load(Ordering::Acquire),
        ExceptionPointers: EXCEPTION.load(Ordering::Acquire),
        ClientPointers: BOOL(0),
    };
    // SAFETY: the handles are this process's and an open file's, and the
    // exception stays where it is while the crashed thread waits in `filter`.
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
    .map_err(|error| std::io::Error::other(error.message()))
}

pub(crate) fn let_it_end() {
    DONE.store(true, Ordering::Release);
}

/// Runs on the thread that crashed: allocate nothing and take no lock here.
unsafe extern "system" fn filter(exception: *const EXCEPTION_POINTERS) -> i32 {
    let Some((watcher, watcher_id)) = WATCHER.get() else {
        return EXCEPTION_CONTINUE_SEARCH;
    };
    // SAFETY: returns the calling thread's id and touches nothing.
    let id = unsafe { GetCurrentThreadId() };
    // The watcher itself crashed: nobody is left to wait for.
    if id == *watcher_id {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if !CLAIMED.swap(true, Ordering::AcqRel) {
        let (mut low, mut high) = (0, 0);
        // SAFETY: writes the two numbers it is given.
        unsafe { GetCurrentThreadStackLimits(&mut low, &mut high) };
        STACK[0].store(low, Ordering::Release);
        STACK[1].store(high, Ordering::Release);
        CRASHED.store(id, Ordering::Release);
        EXCEPTION.store(exception.cast_mut(), Ordering::Release);
        watcher.unpark();
    }
    let mut waited = Duration::ZERO;
    while !DONE.load(Ordering::Acquire) && waited < WAIT {
        std::thread::sleep(STEP);
        waited += STEP;
    }
    EXCEPTION_CONTINUE_SEARCH
}

fn describe(record: &EXCEPTION_RECORD) -> String {
    let code = record.ExceptionCode.0.cast_unsigned();
    let name = match code {
        0xC000_0005 => "access violation",
        0xC000_0006 => "a file or disk stopped answering",
        0xC000_001D => "illegal instruction",
        0xC000_0094 => "division by zero",
        0xC000_00FD => "stack overflow",
        0x8000_0003 => "breakpoint",
        0xE06D_7363 => "C++ exception",
        _ => "exception",
    };
    let known = record.NumberParameters.min(2) == 2;
    if code != 0xC000_0005 || !known {
        return format!("{name} ({code:#010X})");
    }
    let access = match record.ExceptionInformation[0] {
        0 => "reading",
        1 => "writing",
        _ => "running",
    };
    let address = record.ExceptionInformation[1];
    format!("{name} ({code:#010X}) {access} {address:#x}")
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn walk(context: &CONTEXT, [low, high]: [usize; 2]) -> Stack {
    use windows::Win32::System::Diagnostics::Debug::{
        RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER,
    };

    let mut stack = Stack::default();
    let mut at = *context;
    loop {
        let address = program_counter(&at);
        // A return address is after its call, which may be the next line's.
        let call = usize::from(!stack.is_empty());
        if address == 0 || !stack.push(address - call) {
            return stack;
        }
        let pointer = stack_pointer(&at);
        // Only that thread's own stack is read: anything else may not be there.
        if pointer < low || pointer.saturating_add(size_of::<usize>()) > high {
            return stack;
        }
        let mut base = 0;
        // SAFETY: looks the address up in the loaded modules' tables.
        let entry = unsafe { RtlLookupFunctionEntry(address as _, &mut base, None) };
        if entry.is_null() {
            // SAFETY: `pointer` is inside the waiting thread's stack.
            unsafe { leave_leaf(&mut at, pointer) };
        } else {
            let (mut data, mut frame) = (std::ptr::null_mut(), 0);
            // SAFETY: `entry` is the entry of `address` in the module at
            // `base`, and `at` the registers there; the stack it reads is the
            // waiting thread's.
            unsafe {
                RtlVirtualUnwind(
                    UNW_FLAG_NHANDLER,
                    base,
                    address as _,
                    entry,
                    &mut at,
                    &mut data,
                    &mut frame,
                    None,
                );
            }
        }
        // Every step goes out, or this would not end.
        if stack_pointer(&at) < pointer
            || (stack_pointer(&at) == pointer && program_counter(&at) == address)
        {
            return stack;
        }
    }
}

/// Without tables to unwind by: where it crashed, and no more.
#[cfg(target_arch = "x86")]
fn walk(context: &CONTEXT, _stack: [usize; 2]) -> Stack {
    let mut stack = Stack::default();
    stack.push(context.Eip as usize);
    stack
}

#[cfg(target_arch = "x86_64")]
fn program_counter(context: &CONTEXT) -> usize {
    context.Rip as usize
}

#[cfg(target_arch = "x86_64")]
fn stack_pointer(context: &CONTEXT) -> usize {
    context.Rsp as usize
}

/// Go from a function that has no unwind entry, and so moved no stack, to its
/// caller.
///
/// # Safety
/// `stack` is readable.
#[cfg(target_arch = "x86_64")]
unsafe fn leave_leaf(context: &mut CONTEXT, stack: usize) {
    // SAFETY: the caller's promise.
    context.Rip = unsafe { (stack as *const u64).read_unaligned() };
    context.Rsp += 8;
}

#[cfg(target_arch = "aarch64")]
fn program_counter(context: &CONTEXT) -> usize {
    context.Pc as usize
}

#[cfg(target_arch = "aarch64")]
fn stack_pointer(context: &CONTEXT) -> usize {
    context.Sp as usize
}

/// Go from a function that has no unwind entry to its caller, which is still
/// in the link register.
///
/// # Safety
/// None needed here; the other processors read the stack.
#[cfg(target_arch = "aarch64")]
unsafe fn leave_leaf(context: &mut CONTEXT, _stack: usize) {
    // SAFETY: every form of the general registers is plain numbers.
    context.Pc = unsafe { context.Anonymous.Anonymous.Lr };
}

fn thread_name(id: u32) -> Option<String> {
    // SAFETY: the handle is closed below, and the text the system allocated is
    // freed after it was copied.
    unsafe {
        let thread = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let name = GetThreadDescription(thread);
        let _ = CloseHandle(thread);
        let name = name.ok()?;
        let text = name.to_string().ok();
        LocalFree(Some(HLOCAL(name.0.cast())));
        text.filter(|text| !text.is_empty())
    }
}

pub(crate) fn name() -> String {
    // `GetVersionEx` answers what the program's manifest says it knows.
    windows::core::link!("ntdll.dll" "system" fn RtlGetVersion(version: *mut OSVERSIONINFOW) -> i32);
    let mut version = OSVERSIONINFOW {
        dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32,
        ..Default::default()
    };
    // SAFETY: fills in the structure, which says how large it is.
    unsafe { RtlGetVersion(&mut version) };
    let OSVERSIONINFOW {
        dwMajorVersion: major,
        dwMinorVersion: minor,
        dwBuildNumber: build,
        ..
    } = version;
    format!("Windows {major}.{minor}.{build}")
}

pub(crate) fn ask(title: &str, question: &str) -> Option<bool> {
    let (title, question) = (HSTRING::from(title), HSTRING::from(question));
    let style = MB_YESNO | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST;
    // SAFETY: both texts outlive the call, which owns no window of ours.
    let answer = unsafe { MessageBoxW(None, &question, &title, style) };
    Some(answer == IDYES)
}

pub(crate) fn show_message(title: &str, text: &str) -> bool {
    let (title, text) = (HSTRING::from(title), HSTRING::from(text));
    let style = MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_TOPMOST;
    // SAFETY: both texts outlive the call, which owns no window of ours.
    let answer = unsafe { MessageBoxW(None, &text, &title, style) };
    answer.0 != 0
}

pub(crate) fn capture() -> Stack {
    let mut stack = Stack::default();
    backtrace::trace(|frame| stack.push((frame.ip() as usize).saturating_sub(1)));
    stack
}

pub(crate) fn module_of(address: usize) -> Option<(String, usize)> {
    let mut module = HMODULE::default();
    let flags =
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT;
    let mut path = [0_u16; 1024];
    // SAFETY: with these flags the "name" is an address, which is only looked
    // up; the path is written into the buffer, whose length goes along.
    let length = unsafe {
        GetModuleHandleExW(flags, PCWSTR(address as *const u16), &mut module).ok()?;
        GetModuleFileNameW(Some(module), &mut path)
    };
    let path = String::from_utf16_lossy(&path[..length as usize]);
    let name = path.rsplit(['\\', '/']).next()?.to_owned();
    Some((name, address - module.0 as usize))
}

/// The program itself.
pub(crate) fn program() -> Option<crate::Module> {
    // SAFETY: without a name it is the program, which stays loaded.
    let base = unsafe { GetModuleHandleW(None) }.ok()?.0 as usize;
    let (name, _) = module_of(base)?;
    let build = build_at(base);
    Some(crate::Module { name, build })
}

/// The build of the module loaded at `base`.
pub(crate) fn build_at(base: usize) -> Option<String> {
    let read = |at: usize, into: &mut [u8]| {
        let from = base.checked_add(at)? as *const u8;
        // SAFETY: `base` is where a loaded module starts, and what is asked
        // for are its headers, which stay loaded with it. The loader has
        // followed the same offsets.
        unsafe { std::ptr::copy_nonoverlapping(from, into.as_mut_ptr(), into.len()) };
        Some(())
    };
    crate::build::pe(&read)
}
