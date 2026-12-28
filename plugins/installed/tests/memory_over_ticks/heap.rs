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

/// glibc: the executable's `malloc` family comes before the C library's in
/// symbol lookup, for every library of the process, so these definitions see
/// each call and pass it on to the C library's own functions.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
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
        ptr.cast::<u8>()
            .add(malloc_usable_size(ptr) - NOTE)
            .cast::<usize>()
    }

    /// The size `ptr` was asked for with, or for a block made past these
    /// definitions (`valloc`), the size the C library gave it.
    unsafe fn size(ptr: *mut c_void) -> isize {
        let given = malloc_usable_size(ptr);
        if given >= NOTE {
            let asked = note(ptr).read();
            if note(ptr).add(1).read() == asked ^ ptr as usize ^ OURS {
                return asked as isize;
            }
        }
        given as isize
    }

    unsafe fn write_note(ptr: *mut c_void, asked: usize) {
        note(ptr).write(asked);
        note(ptr).add(1).write(asked ^ ptr as usize ^ OURS);
    }

    unsafe fn made(ptr: *mut c_void, asked: usize) -> *mut c_void {
        if !ptr.is_null() {
            write_note(ptr, asked);
            BYTES.fetch_add(asked as isize, Ordering::Relaxed);
            BLOCKS.fetch_add(1, Ordering::Relaxed);
        }
        ptr
    }

    // SAFETY (all of them): the arguments go to the C library's own function of
    // the same contract, with room for the note after what was asked for (a
    // size too large for it stays too large), and the counters are atomics,
    // which never allocate.

    #[no_mangle]
    unsafe extern "C" fn malloc(size: usize) -> *mut c_void {
        made(__libc_malloc(size.saturating_add(NOTE)), size)
    }

    #[no_mangle]
    unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
        let asked = count.saturating_mul(size);
        made(__libc_calloc(1, asked.saturating_add(NOTE)), asked)
    }

    #[no_mangle]
    unsafe extern "C" fn realloc(ptr: *mut c_void, new_size: usize) -> *mut c_void {
        if ptr.is_null() {
            return malloc(new_size);
        }
        if new_size == 0 {
            // What the C library does.
            free(ptr);
            return std::ptr::null_mut();
        }
        let old = size(ptr);
        let new = __libc_realloc(ptr, new_size.saturating_add(NOTE));
        if !new.is_null() {
            write_note(new, new_size);
            BYTES.fetch_add(new_size as isize - old, Ordering::Relaxed);
        }
        new
    }

    #[no_mangle]
    unsafe extern "C" fn free(ptr: *mut c_void) {
        if !ptr.is_null() {
            BYTES.fetch_sub(size(ptr), Ordering::Relaxed);
            BLOCKS.fetch_sub(1, Ordering::Relaxed);
        }
        __libc_free(ptr);
    }

    #[no_mangle]
    unsafe extern "C" fn memalign(align: usize, size: usize) -> *mut c_void {
        made(__libc_memalign(align, size.saturating_add(NOTE)), size)
    }

    #[no_mangle]
    unsafe extern "C" fn aligned_alloc(align: usize, size: usize) -> *mut c_void {
        made(__libc_memalign(align, size.saturating_add(NOTE)), size)
    }

    #[no_mangle]
    unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: usize, size: usize) -> c_int {
        if !align.is_power_of_two() || align % size_of::<*mut c_void>() != 0 {
            return EINVAL;
        }
        let ptr = made(__libc_memalign(align, size.saturating_add(NOTE)), size);
        if ptr.is_null() {
            return ENOMEM;
        }
        *out = ptr;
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

    #[link(name = "kernel32")]
    extern "system" {
        fn GetProcessHeap() -> *mut c_void;
        fn HeapLock(heap: *mut c_void) -> i32;
        fn HeapUnlock(heap: *mut c_void) -> i32;
        fn HeapWalk(heap: *mut c_void, entry: *mut Entry) -> i32;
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
