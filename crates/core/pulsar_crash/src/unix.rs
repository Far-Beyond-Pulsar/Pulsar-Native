//! Linux and macOS: handlers for the signals a crash raises.
//!
//! The handler runs on the thread that crashed. Only that thread can walk its
//! own stack, so it does, into memory set aside for it, then wakes the
//! watching thread through a pipe and waits.
//!
//! Signals arrive on the thread's alternate stack, so that a stack that ran out
//! can still be told. The one Rust gives a thread is too small to walk a stack
//! on, so any other crash is sent round again to be handled on the thread's own.

use std::cell::UnsafeCell;
use std::ffi::{CStr, c_int, c_void};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use crate::{Crash, Stack};

/// How long the thread that crashed waits before it lets the process end, in
/// steps of 5 ms.
const WAIT_STEPS: u32 = 15 * 200;
/// How long the watcher waits for the stack: walking it takes a lock of the
/// system's loader, which the thread that crashed may itself hold.
const STACK_WAIT_MS: c_int = 3_000;
/// An access this close to the stack pointer is the stack running out.
const NEAR_STACK: usize = 64 * 1024;

const SIGNALS: [c_int; 6] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
    libc::SIGTRAP,
];

/// What the handler leaves for the watcher.
struct Caught {
    signal: c_int,
    address: usize,
    overflow: bool,
    thread: [u8; 64],
    stack: Stack,
}

struct Shared(UnsafeCell<Caught>);

// SAFETY: one thread writes it (`CLAIMED`) and the watcher reads it after that
// thread's byte in the pipe.
unsafe impl Sync for Shared {}

static CAUGHT: Shared = Shared(UnsafeCell::new(Caught {
    signal: 0,
    address: 0,
    overflow: false,
    thread: [0; 64],
    stack: Stack::EMPTY,
}));
static CLAIMED: AtomicBool = AtomicBool::new(false);
static WATCHED: AtomicBool = AtomicBool::new(false);
static DONE: AtomicBool = AtomicBool::new(false);
/// The pipe's two ends: what the watcher reads and what the handler writes.
static PIPE: [AtomicI32; 2] = [AtomicI32::new(-1), AtomicI32::new(-1)];

/// The handlers there were before, in the order of [`SIGNALS`].
struct Before(UnsafeCell<[MaybeUninit<libc::sigaction>; SIGNALS.len()]>);

// SAFETY: written before the handlers that read it are in place.
unsafe impl Sync for Before {}

static BEFORE: Before = Before(UnsafeCell::new([MaybeUninit::zeroed(); SIGNALS.len()]));

pub(crate) fn install() -> bool {
    let mut ends = [-1; 2];
    // SAFETY: writes the pipe's two ends into the array.
    if unsafe { libc::pipe(ends.as_mut_ptr()) } != 0 {
        return false;
    }
    for (end, slot) in ends.into_iter().zip(&PIPE) {
        // SAFETY: a descriptor of this process: programs it starts do not get it.
        unsafe { libc::fcntl(end, libc::F_SETFD, libc::FD_CLOEXEC) };
        slot.store(end, Ordering::Release);
    }
    for (index, signal) in SIGNALS.into_iter().enumerate() {
        // SAFETY: a zeroed `sigaction` is an empty one. `on_signal` has the
        // signature `SA_SIGINFO` asks for. The old handler goes into this
        // signal's own slot, which nothing reads until `on_signal` runs.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = on_signal as *const () as usize;
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&mut action.sa_mask);
            let before = BEFORE.0.get().cast::<libc::sigaction>().add(index);
            libc::sigaction(signal, &action, before);
        }
    }
    true
}

pub(crate) fn wait() -> Crash {
    WATCHED.store(true, Ordering::Release);
    let pipe = PIPE[0].load(Ordering::Acquire);
    // The first byte: a crash. The second: its stack.
    read_byte(pipe, -1);
    let whole = read_byte(pipe, STACK_WAIT_MS);
    // SAFETY: the handler wrote all but the stack before the first byte, and
    // the stack before the second.
    let caught = unsafe { &*CAUGHT.0.get() };
    let thread = CStr::from_bytes_until_nul(&caught.thread).unwrap_or_default();
    let thread = thread.to_string_lossy();
    Crash {
        what: describe(caught),
        thread: (!thread.is_empty()).then(|| thread.into_owned()),
        stack: if whole {
            caught.stack
        } else {
            Stack::default()
        },
    }
}

/// Wait `timeout` ms (-1: for ever) for a byte.
fn read_byte(pipe: c_int, timeout: c_int) -> bool {
    loop {
        let mut asked = libc::pollfd {
            fd: pipe,
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: one descriptor, as said.
        let ready = unsafe { libc::poll(&mut asked, 1, timeout) };
        if ready == 0 {
            return false;
        }
        let mut byte = 0_u8;
        // SAFETY: reads at most the one byte there is room for.
        if ready > 0 && unsafe { libc::read(pipe, (&raw mut byte).cast(), 1) } == 1 {
            return true;
        }
    }
}

pub(crate) fn let_it_end() {
    DONE.store(true, Ordering::Release);
}

/// Runs on the thread that crashed: only what a signal handler may do.
unsafe extern "C" fn on_signal(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    if WATCHED.load(Ordering::Acquire) {
        // SAFETY: the system's pointers, while its handler runs.
        if !CLAIMED.load(Ordering::Acquire)
            // SAFETY: `asked` is one `pollfd`, as the count says, and lives across the call.
            && unsafe { move_off_alternate_stack(signal, info, context) }
        {
            return;
        }
        if !CLAIMED.swap(true, Ordering::AcqRel) {
            // SAFETY: `CLAIMED` lets one thread in, once, and the system's
            // pointers are valid while its handler runs.
            unsafe { catch(signal, info, context) };
        }
        for _ in 0..WAIT_STEPS {
            if DONE.load(Ordering::Acquire) {
                break;
            }
            // SAFETY: allowed in a handler.
            unsafe { libc::usleep(5_000) };
        }
    }
    // SAFETY: as above.
    unsafe { go_on(signal, info) };
}

fn is_overflow(signal: c_int, address: usize, registers: Option<Registers>) -> bool {
    signal != libc::SIGABRT && registers.is_some_and(|at| address.abs_diff(at.stack) < NEAR_STACK)
}

/// Whether this is the alternate stack and the thread's own has room: then the
/// signal is set to come again on the thread's own, and the handler returns.
///
/// # Safety
/// Called by the handler of `signal` with what it was given.
unsafe fn move_off_alternate_stack(
    signal: c_int,
    info: *mut libc::siginfo_t,
    context: *mut c_void,
) -> bool {
    // SAFETY: a zeroed `stack_t` is filled in by the call, which changes nothing.
    let on_it = unsafe {
        let mut stack: libc::stack_t = std::mem::zeroed();
        libc::sigaltstack(std::ptr::null(), &mut stack) == 0
            && stack.ss_flags & libc::SS_ONSTACK != 0
    };
    // SAFETY: the system's description of this signal and its registers.
    let (address, registers) = unsafe { ((*info).si_addr() as usize, registers(context)) };
    if !on_it || is_overflow(signal, address, registers) {
        return false;
    }
    // SAFETY: the action `install` set, changed only in the stack it runs on.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        // Once: a signal raised on the alternate stack itself stays there.
        if libc::sigaction(signal, std::ptr::null(), &mut action) != 0
            || action.sa_flags & libc::SA_ONSTACK == 0
        {
            return false;
        }
        action.sa_flags &= !libc::SA_ONSTACK;
        if libc::sigaction(signal, &action, std::ptr::null_mut()) != 0 {
            return false;
        }
        again(signal, info);
    }
    true
}

/// Have the signal of this handler come once more, after it returns. A
/// faulting instruction runs again and faults again. A signal somebody sent
/// (`abort`, `kill`) has to be sent again.
///
/// # Safety
/// Called by the handler of `signal` with what it was given.
unsafe fn again(signal: c_int, info: *mut libc::siginfo_t) {
    // SAFETY: the system's description of this signal; `raise` is allowed here.
    unsafe {
        let sent = (*info).si_code <= 0 || matches!(signal, libc::SIGABRT | libc::SIGTRAP);
        if sent {
            libc::raise(signal);
        }
    }
}

/// # Safety
/// Called once, by a signal handler with what it was given.
unsafe fn catch(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // SAFETY: nobody else has it until the first byte is written, and the
    // watcher leaves the stack alone until the second.
    let caught = unsafe { &mut *CAUGHT.0.get() };
    caught.signal = signal;
    // SAFETY: the system's description of this signal.
    caught.address = unsafe { (*info).si_addr() } as usize;
    // SAFETY: the registers of the interrupted code.
    let registers = unsafe { registers(context) };
    caught.overflow = is_overflow(signal, caught.address, registers);
    // SAFETY: writes a name that ends in a zero into the buffer.
    unsafe {
        #[cfg(target_os = "linux")]
        libc::prctl(libc::PR_GET_NAME, caught.thread.as_mut_ptr());
        #[cfg(target_os = "macos")]
        libc::pthread_getname_np(
            libc::pthread_self(),
            caught.thread.as_mut_ptr().cast(),
            caught.thread.len(),
        );
    }
    tell();
    if let Some(at) = registers {
        caught.stack.push(at.code);
    }
    // The handler's own stack is small, and one that overflowed is long.
    if !caught.overflow {
        walk(&mut caught.stack, registers);
    }
    tell();
}

/// The calls out from `from`, which the stack already has; all of them,
/// this handler's too, when it is not known.
#[cfg(not(target_os = "macos"))]
fn walk(stack: &mut Stack, from: Option<Registers>) {
    let mut found = from.is_none();
    let step = |frame: &backtrace::Frame| {
        let address = frame.ip() as usize;
        if found {
            return stack.push(address.saturating_sub(1));
        }
        found = from.is_some_and(|from| from.code == address);
        true
    };
    // SAFETY: the unsynchronized form takes no lock of the crate's, which the
    // code that crashed might hold. No other thread walks a stack through it.
    unsafe { backtrace::trace_unsynchronized(step) };
}

/// The calls out from `from`, which the stack already has. The system's
/// unwinder does not say where a signal came in, but every program for macOS
/// keeps a chain of frames: the caller's frame, then the address to return to.
#[cfg(target_os = "macos")]
fn walk(stack: &mut Stack, from: Option<Registers>) {
    const WORD: usize = size_of::<usize>();
    /// A system library may sign an address in the bits above these.
    const ADDRESS: usize = (1 << 47) - 1;

    let Some(from) = from else {
        return;
    };
    // SAFETY: both only read what the system keeps of the calling thread.
    let (high, size) = unsafe {
        let thread = libc::pthread_self();
        (
            libc::pthread_get_stackaddr_np(thread) as usize,
            libc::pthread_get_stacksize_np(thread),
        )
    };
    let mut frame = from.frame;
    let mut inside = from.stack.max(high.saturating_sub(size));
    // Only this thread's own stack is read, and every step goes out.
    while frame >= inside && frame % WORD == 0 && frame.saturating_add(2 * WORD) <= high {
        // SAFETY: two aligned words in the used part of this thread's stack.
        let [caller, back] = unsafe { (frame as *const [usize; 2]).read() };
        let back = back & ADDRESS;
        if back == 0 || !stack.push(back - 1) {
            return;
        }
        inside = frame + 2 * WORD;
        frame = caller;
    }
}

fn tell() {
    let byte = 1_u8;
    // SAFETY: writes one byte; allowed in a handler.
    unsafe {
        libc::write(PIPE[1].load(Ordering::Acquire), (&raw const byte).cast(), 1);
    }
}

/// Put the handler from before back, and have the signal come again.
///
/// # Safety
/// Called by the handler of `signal` with what it was given.
unsafe fn go_on(signal: c_int, info: *mut libc::siginfo_t) {
    let Some(index) = SIGNALS.iter().position(|known| *known == signal) else {
        return;
    };
    // SAFETY: the slot `install` filled for this signal.
    unsafe {
        let before = BEFORE.0.get().cast::<libc::sigaction>().add(index);
        libc::sigaction(signal, before, std::ptr::null_mut());
    }
    // SAFETY: the caller's promise.
    unsafe { again(signal, info) };
}

/// Where the interrupted code was.
#[derive(Clone, Copy)]
struct Registers {
    code: usize,
    stack: usize,
    /// The innermost of the chain of frames ([`walk`]).
    #[cfg(target_os = "macos")]
    frame: usize,
}

/// The interrupted code's registers, where this knows how the
/// system keeps them.
///
/// # Safety
/// `context` is what the system gave the handler.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
unsafe fn registers(context: *mut c_void) -> Option<Registers> {
    // SAFETY: the caller's promise.
    let registers = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext.gregs };
    let register = |number: c_int| registers[number as usize] as usize;
    Some(Registers {
        code: register(libc::REG_RIP),
        stack: register(libc::REG_RSP),
    })
}

/// # Safety
/// `context` is what the system gave the handler.
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
unsafe fn registers(context: *mut c_void) -> Option<Registers> {
    // SAFETY: the caller's promise.
    let machine = unsafe { &(*context.cast::<libc::ucontext_t>()).uc_mcontext };
    Some(Registers {
        code: machine.pc as usize,
        stack: machine.sp as usize,
    })
}

/// # Safety
/// `context` is what the system gave the handler.
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
unsafe fn registers(context: *mut c_void) -> Option<Registers> {
    // SAFETY: the caller's promise; the machine's part is behind a pointer.
    let state = unsafe { &(*(*context.cast::<libc::ucontext_t>()).uc_mcontext).__ss };
    Some(Registers {
        code: state.__pc as usize,
        stack: state.__sp as usize,
        frame: state.__fp as usize,
    })
}

/// # Safety
/// `context` is what the system gave the handler.
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
unsafe fn registers(context: *mut c_void) -> Option<Registers> {
    // SAFETY: the caller's promise; the machine's part is behind a pointer.
    let state = unsafe { &(*(*context.cast::<libc::ucontext_t>()).uc_mcontext).__ss };
    Some(Registers {
        code: state.__rip as usize,
        stack: state.__rsp as usize,
        frame: state.__rbp as usize,
    })
}

/// # Safety
/// None needed: it is not read.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
unsafe fn registers(_context: *mut c_void) -> Option<Registers> {
    None
}

fn describe(caught: &Caught) -> String {
    if caught.overflow {
        return "stack overflow".to_owned();
    }
    let (name, short) = match caught.signal {
        libc::SIGSEGV => ("segmentation fault", "SIGSEGV"),
        libc::SIGBUS => ("bus error", "SIGBUS"),
        libc::SIGILL => ("illegal instruction", "SIGILL"),
        libc::SIGFPE => ("arithmetic error", "SIGFPE"),
        libc::SIGABRT => return "the program gave up (SIGABRT)".to_owned(),
        libc::SIGTRAP => return "breakpoint (SIGTRAP)".to_owned(),
        _ => ("signal", "?"),
    };
    format!("{name} ({short}) at {:#x}", caught.address)
}

pub(crate) fn name() -> String {
    let mut found = MaybeUninit::<libc::utsname>::zeroed();
    // SAFETY: fills the structure in; its texts end in a zero.
    let release = unsafe {
        if libc::uname(found.as_mut_ptr()) != 0 {
            return std::env::consts::OS.to_owned();
        }
        CStr::from_ptr((*found.as_ptr()).release.as_ptr()).to_string_lossy()
    };
    format!("{} {release}", std::env::consts::OS)
}

/// Neither system has a window to ask in that needs no toolkit.
pub(crate) fn ask(_title: &str, _question: &str) -> Option<bool> {
    None
}

/// Through a program of the system's: a library for windows would be in every
/// game for this one message.
pub(crate) fn show_message(title: &str, text: &str) -> bool {
    let has_display = cfg!(target_os = "macos")
        || ["WAYLAND_DISPLAY", "DISPLAY"]
            .iter()
            .any(|name| std::env::var_os(name).is_some_and(|display| !display.is_empty()));
    has_display
        && dialogs(title, text).into_iter().any(|(program, args)| {
            std::process::Command::new(program)
                .args(args)
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                // Closed is read, whatever the program answers then.
                .status()
                .is_ok()
        })
}

/// The programs that can show a message, and what to start each with. The first
/// one there is shows it.
fn dialogs(title: &str, text: &str) -> Vec<(&'static str, Vec<String>)> {
    let args = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect();
    if cfg!(target_os = "macos") {
        // The texts are the script's arguments, so nothing in them is a script.
        let alert = "display alert (item 1 of argv) message (item 2 of argv) as critical";
        let script = [
            "-e",
            "on run argv",
            "-e",
            alert,
            "-e",
            "end run",
            title,
            text,
        ];
        return vec![("/usr/bin/osascript", args(&script))];
    }
    let (zenity_title, zenity_text) = (format!("--title={title}"), format!("--text={text}"));
    let zenity = [
        "--error",
        "--no-markup",
        "--width=480",
        &zenity_title,
        &zenity_text,
    ];
    vec![
        ("zenity", args(&zenity)),
        ("kdialog", args(&["--title", title, "--error", text])),
        (
            "xmessage",
            args(&["-center", &format!("{title}\n\n{text}")]),
        ),
    ]
}

pub(crate) fn capture() -> Stack {
    let mut stack = Stack::default();
    backtrace::trace(|frame| stack.push((frame.ip() as usize).saturating_sub(1)));
    stack
}

pub(crate) fn module_of(address: usize) -> Option<(String, usize)> {
    let mut found = MaybeUninit::<libc::Dl_info>::zeroed();
    // SAFETY: the address is only looked up; what is written is a name that
    // lives as long as its module.
    let (path, base) = unsafe {
        if libc::dladdr(address as *const c_void, found.as_mut_ptr()) == 0 {
            return None;
        }
        let found = found.assume_init();
        if found.dli_fname.is_null() {
            return None;
        }
        (CStr::from_ptr(found.dli_fname), found.dli_fbase as usize)
    };
    let path = path.to_string_lossy();
    let name = path.rsplit('/').next()?.to_owned();
    Some((name, address - base))
}

/// The program itself.
pub(crate) fn program() -> Option<crate::Module> {
    // SAFETY: reads what the system told the process at its start.
    #[cfg(target_os = "linux")]
    let inside = unsafe { libc::getauxval(libc::AT_PHDR) } as usize;
    // SAFETY: the first image is the program, which stays loaded.
    #[cfg(target_os = "macos")]
    let inside = unsafe { _dyld_get_image_header(0) } as usize;
    let (name, offset) = module_of(inside)?;
    let build = build_at(inside - offset);
    Some(crate::Module { name, build })
}

#[cfg(target_os = "macos")]
unsafe extern "C" {
    fn _dyld_get_image_header(index: u32) -> *const c_void;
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
    #[cfg(target_os = "linux")]
    return crate::build::elf(&read);
    #[cfg(target_os = "macos")]
    return crate::build::mach(&read);
}
