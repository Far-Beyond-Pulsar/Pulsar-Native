//! The live heap of the whole process, as the C allocator sees it.
//!
//! A `#[global_allocator]` cannot count it. The engine is linked from shared
//! libraries (`-C prefer-dynamic`), and each one allocates and frees through
//! its own copy of Rust's allocator shims. A counting allocator in the test
//! executable then sees a block made in the executable and freed in a library
//! as a leak, and one made in a library and freed in the executable as memory
//! given back twice. All of them end in the platform's allocator, so that is
//! where the blocks are counted.

#[derive(Clone, Copy, Debug)]
pub struct Heap {
    pub bytes: isize,
    pub blocks: isize,
}

/// Every live block of the process, and their bytes.
pub fn heap() -> Heap {
    platform::heap()
}

/// The threads of the process as one number, which changes when one starts or
/// ends. It holds no memory of its own, which would be counted.
pub fn threads() -> u64 {
    platform::threads()
}

/// One thread in [`threads`], which adds them up. The system gives the id of a
/// thread that ended to a new one, so when it started counts too.
#[cfg(not(target_os = "macos"))]
fn thread(id: u64, started: u64) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};

    let mut hasher = DefaultHasher::new();
    (id, started).hash(&mut hasher);
    hasher.finish()
}

/// glibc: the executable's `malloc` family comes before the C library's in
/// symbol lookup, for every library of the process, so these definitions see
/// each call and pass it on to the C library's own functions.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
#[expect(
    clippy::undocumented_unsafe_blocks,
    reason = "one contract for all of them, said above the exported functions"
)]
mod platform {
    use std::ffi::{c_int, c_void};
    use std::sync::atomic::{AtomicIsize, Ordering};

    use super::Heap;

    static BYTES: AtomicIsize = AtomicIsize::new(0);
    static BLOCKS: AtomicIsize = AtomicIsize::new(0);

    pub fn heap() -> Heap {
        Heap {
            bytes: BYTES.load(Ordering::SeqCst),
            blocks: BLOCKS.load(Ordering::SeqCst),
        }
    }

    pub fn threads() -> u64 {
        let mut all = 0u64;
        for task in std::fs::read_dir("/proc/self/task").expect("the threads can be listed") {
            let task = task.expect("a thread");
            // One that ended since is not there to read.
            let Ok(stat) = std::fs::read_to_string(task.path().join("stat")) else {
                continue;
            };
            // `id (name) state ...`: the name may hold anything, and the start
            // is the 20th field after it.
            let (id, _) = stat.split_once(' ').expect("a thread's id");
            let (_, fields) = stat.rsplit_once(')').expect("a thread's name");
            let started = fields.split_whitespace().nth(19).expect("its start");
            all = all.wrapping_add(super::thread(id.parse().unwrap(), started.parse().unwrap()));
        }
        all
    }

    const EINVAL: c_int = 22;
    const ENOMEM: c_int = 12;

    extern "C" {
        fn __libc_malloc(size: usize) -> *mut c_void;
        fn __libc_calloc(count: usize, size: usize) -> *mut c_void;
        fn __libc_realloc(ptr: *mut c_void, size: usize) -> *mut c_void;
        fn __libc_memalign(align: usize, size: usize) -> *mut c_void;
        fn __libc_free(ptr: *mut c_void);
        fn malloc_usable_size(ptr: *mut c_void) -> usize;
    }

    /// Two words at the end of every block: the size it was asked for, and that
    /// size mixed with the block's address, which says that the first is ours.
    /// `malloc_usable_size` cannot stand in for it: the C library gives a block
    /// the rest of a chunk too small to keep, so the same request is 16 bytes
    /// more or less from one time to the next.
    const NOTE: usize = 2 * size_of::<usize>();
    const OURS: usize = 0x6b63_6f6c_6264_6e65_u64 as usize;

    unsafe fn note(ptr: *mut c_void) -> *mut usize {
        unsafe { ptr.cast::<u8>().add(malloc_usable_size(ptr) - NOTE) }.cast::<usize>()
    }

    /// The size `ptr` was asked for with, or for a block made past these
    /// definitions (`valloc`), the size the C library gave it.
    unsafe fn size(ptr: *mut c_void) -> isize {
        let given = unsafe { malloc_usable_size(ptr) };
        if given >= NOTE {
            let asked = unsafe { note(ptr).read() };
            if unsafe { note(ptr).add(1).read() } == asked ^ ptr as usize ^ OURS {
                return asked as isize;
            }
        }
        given as isize
    }

    unsafe fn write_note(ptr: *mut c_void, asked: usize) {
        unsafe { note(ptr).write(asked) };
        unsafe { note(ptr).add(1).write(asked ^ ptr as usize ^ OURS) };
    }

    unsafe fn made(ptr: *mut c_void, asked: usize) -> *mut c_void {
        if !ptr.is_null() {
            unsafe { write_note(ptr, asked) };
            BYTES.fetch_add(asked as isize, Ordering::Relaxed);
            BLOCKS.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    // SAFETY (all of them, the helpers above too): the arguments go to the C
    // library's own function of the same contract, with room for the note after
    // what was asked for (a size too large for it stays too large), and the
    // counters are atomics, which never allocate. The helpers are given live
    // blocks of that library; `note` is used only on ones of at least `NOTE`
    // usable bytes, whose last two words are aligned for a `usize`.

    #[no_mangle]
    unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
        unsafe { made(__libc_malloc(size.saturating_add(NOTE)), size) }
    }

    #[no_mangle]
    unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
        let asked = count.saturating_mul(size);
        unsafe { made(__libc_calloc(1, asked.saturating_add(NOTE)), asked) }
    }

    #[no_mangle]
    unsafe extern "C" fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void {
        if ptr.is_null() {
            return unsafe { malloc(new_size) };
        }
        if new_size == 0 {
            // What the C library does.
            unsafe { free(ptr) };
            return std::ptr::null_mut();
        }
        let old = unsafe { size(ptr) };
        let new = unsafe { __libc_realloc(ptr, new_size.saturating_add(NOTE)) };
        if !new.is_null() {
            unsafe { write_note(new, new_size) };
            BYTES.fetch_add(new_size as isize - old, Ordering::Relaxed);
        }
        new
    }

    #[no_mangle]
    unsafe extern "C" fn free(ptr: *mut c_void) {
        if !ptr.is_null() {
            BYTES.fetch_sub(unsafe { size(ptr) }, Ordering::Relaxed);
            BLOCKS.fetch_sub(1, Ordering::Relaxed);
        }
        unsafe { __libc_free(ptr) };
    }

    #[no_mangle]
    unsafe extern "C" fn memalign(align: usize, size: usize) -> *mut c_void {
        unsafe { made(__libc_memalign(align, size.saturating_add(NOTE)), size) }
    }

    #[no_mangle]
    unsafe extern "C" fn aligned_alloc(align: usize, size: usize) -> *mut c_void {
        unsafe { made(__libc_memalign(align, size.saturating_add(NOTE)), size) }
    }

    #[no_mangle]
    unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> c_int {
        if !align.is_power_of_two() || !align.is_multiple_of(size_of::<*mut c_void>()) {
            return EINVAL;
        }
        let ptr = unsafe { made(__libc_memalign(align, size.saturating_add(NOTE)), size) };
        if ptr.is_null() {
            return ENOMEM;
        }
        unsafe { *out = ptr };
        0
    }
}

/// Windows: Rust's `System` and the C runtime both allocate from the process
/// heap, which lists its blocks.
#[cfg(windows)]
mod platform {
    use std::ffi::c_void;

    use super::Heap;

    const BUSY: u16 = 0x0004;

    /// `PROCESS_HEAP_ENTRY`.
    #[repr(C)]
    struct Entry {
        data: *mut c_void,
        bytes: u32,
        overhead: u8,
        region: u8,
        flags: u16,
        /// The union of `Block` and `Region`: two `u32` and two pointers.
        more: [usize; 2 + 8 / size_of::<usize>()],
    }

    /// `THREADENTRY32`.
    #[repr(C)]
    #[derive(Default)]
    struct ThreadEntry {
        size: u32,
        usage: u32,
        thread: u32,
        process: u32,
        priority: i32,
        priority_change: i32,
        flags: u32,
    }

    /// `TH32CS_SNAPTHREAD`: every thread of the system.
    const SNAPSHOT_THREADS: u32 = 0x0004;
    const INVALID_HANDLE: *mut c_void = usize::MAX as *mut c_void;
    const THREAD_QUERY_LIMITED_INFORMATION: u32 = 0x0800;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetProcessHeap() -> *mut c_void;
        fn HeapLock(heap: *mut c_void) -> i32;
        fn HeapUnlock(heap: *mut c_void) -> i32;
        fn HeapWalk(heap: *mut c_void, entry: *mut Entry) -> i32;
        fn GetCurrentProcessId() -> u32;
        fn CreateToolhelp32Snapshot(flags: u32, process: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry) -> i32;
        fn OpenThread(access: u32, inherit: i32, thread: u32) -> *mut c_void;
        fn GetThreadTimes(
            thread: *mut c_void,
            created: *mut u64,
            exited: *mut u64,
            kernel: *mut u64,
            user: *mut u64,
        ) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    pub fn threads() -> u64 {
        let mut all = 0u64;
        // SAFETY: the entry is laid out as the functions fill it in and says
        // its size, and each handle is closed once, by whoever opened it.
        unsafe {
            let process = GetCurrentProcessId();
            let snapshot = CreateToolhelp32Snapshot(SNAPSHOT_THREADS, 0);
            assert_ne!(snapshot, INVALID_HANDLE, "the threads can be listed");
            let mut entry = ThreadEntry {
                size: size_of::<ThreadEntry>() as u32,
                ..Default::default()
            };
            let mut more = Thread32First(snapshot, &mut entry);
            while more != 0 {
                if entry.process == process {
                    all =
                        all.wrapping_add(super::thread(entry.thread.into(), started(entry.thread)));
                }
                more = Thread32Next(snapshot, &mut entry);
            }
            CloseHandle(snapshot);
        }
        all
    }

    /// When `thread` started, or 0 for one that ended since it was listed.
    unsafe fn started(thread: u32) -> u64 {
        // A `FILETIME` is two `u32`, the lower one first.
        let (mut created, mut exited, mut kernel, mut user) = (0, 0, 0, 0);
        let handle = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, thread);
        if !handle.is_null() {
            GetThreadTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
            CloseHandle(handle);
        }
        created
    }

    pub fn heap() -> Heap {
        let mut total = Heap {
            bytes: 0,
            blocks: 0,
        };
        // SAFETY: the process heap lives as long as the process, stays locked
        // for the walk (nothing here allocates), and `Entry` is laid out as
        // `HeapWalk` fills it in.
        unsafe {
            let heap = GetProcessHeap();
            assert_ne!(HeapLock(heap), 0, "the process heap can be locked");
            let mut entry: Entry = std::mem::zeroed();
            while HeapWalk(heap, &mut entry) != 0 {
                if entry.flags & BUSY != 0 {
                    total.bytes += entry.bytes as isize;
                    total.blocks += 1;
                }
            }
            HeapUnlock(heap);
        }
        total
    }
}

/// macOS: the sum over the process's malloc zones.
#[cfg(target_os = "macos")]
mod platform {
    use std::ffi::c_void;

    use super::Heap;

    /// `malloc_statistics_t`.
    #[repr(C)]
    #[derive(Default)]
    struct Statistics {
        blocks_in_use: u32,
        size_in_use: usize,
        max_size_in_use: usize,
        size_allocated: usize,
    }

    extern "C" {
        fn malloc_zone_statistics(zone: *mut c_void, stats: *mut Statistics);
    }

    /// Not looked at here, so no window is set aside.
    pub fn threads() -> u64 {
        0
    }

    pub fn heap() -> Heap {
        let mut stats = Statistics::default();
        // SAFETY: a null zone asks for all of them, and `stats` is laid out as
        // the function fills it in.
        unsafe { malloc_zone_statistics(std::ptr::null_mut(), &mut stats) };
        Heap {
            bytes: stats.size_in_use as isize,
            blocks: stats.blocks_in_use as isize,
        }
    }
}
