
#[cfg(windows)]
pub fn diag(tag: &str) {
    use std::ffi::c_void;
    #[repr(C)]
    struct Entry { data: *mut c_void, bytes: u32, overhead: u8, region: u8, flags: u16, more: [usize; 3] }
    #[repr(C)]
    struct Te { size: u32, usage: u32, tid: u32, pid: u32, base: i32, delta: i32, flags: u32 }
    #[link(name = "kernel32")]
    extern "system" {
        fn GetProcessHeap() -> *mut c_void;
        fn HeapLock(h: *mut c_void) -> i32;
        fn HeapUnlock(h: *mut c_void) -> i32;
        fn HeapWalk(h: *mut c_void, e: *mut Entry) -> i32;
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Thread32First(h: *mut c_void, e: *mut Te) -> i32;
        fn Thread32Next(h: *mut c_void, e: *mut Te) -> i32;
        fn OpenThread(access: u32, inherit: i32, tid: u32) -> *mut c_void;
        fn CloseHandle(h: *mut c_void) -> i32;
        fn GetThreadDescription(h: *mut c_void, out: *mut *mut u16) -> i32;
        fn LocalFree(p: *mut c_void) -> *mut c_void;
        fn GetModuleHandleExW(flags: u32, addr: *const c_void, out: *mut *mut c_void) -> i32;
        fn GetModuleFileNameW(m: *mut c_void, buf: *mut u16, n: u32) -> u32;
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(p: *mut c_void, out: *mut usize, n: u32) -> i32;
    }
    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationThread(h: *mut c_void, class: u32, out: *mut c_void, n: u32, got: *mut u32) -> i32;
    }
    const N: usize = 1 << 17;
    static mut OLD: [i32; N] = [0; N];
    static mut NEW: [i32; N] = [0; N];
    static mut TIDS: [u32; 512] = [0; 512];
    unsafe {
        let new = &mut *std::ptr::addr_of_mut!(NEW);
        let old = &mut *std::ptr::addr_of_mut!(OLD);
        let tids = &mut *std::ptr::addr_of_mut!(TIDS);
        new.fill(0);
        let heap = GetProcessHeap();
        HeapLock(heap);
        let (mut heap_bytes, mut heap_blocks) = (0u64, 0u64);
        let mut e: Entry = std::mem::zeroed();
        while HeapWalk(heap, &mut e) != 0 {
            if e.flags & 4 != 0 { new[(e.bytes as usize).min(N - 1)] += 1; heap_bytes += e.bytes as u64; heap_blocks += 1; }
        }
        HeapUnlock(heap);
        let mut line = String::with_capacity(8192);
        for i in 0..N {
            if new[i] != old[i] { line += &format!(" {i}:{:+}", new[i] - old[i]); }
        }
        old.copy_from_slice(new);
        if !line.is_empty() { println!("DIAG {tag} sizes{}", &line[..line.len().min(6000)]); }
        let mut now = [0u32; 512];
        let mut n = 0;
        let snap = CreateToolhelp32Snapshot(4, 0);
        let mut t: Te = std::mem::zeroed();
        t.size = std::mem::size_of::<Te>() as u32;
        let mut more = Thread32First(snap, &mut t);
        while more != 0 {
            if t.pid == std::process::id() && n < 512 {
                now[n] = t.tid;
                n += 1;
                if !tids.contains(&t.tid) {
                    let h = OpenThread(0x40, 0, t.tid);
                    let mut start: *const c_void = std::ptr::null();
                    NtQueryInformationThread(h, 9, (&raw mut start).cast(), 8, std::ptr::null_mut());
                    let mut w: *mut u16 = std::ptr::null_mut();
                    let mut name = String::new();
                    if GetThreadDescription(h, &mut w) >= 0 && !w.is_null() {
                        let len = (0..).take_while(|&i| *w.add(i) != 0).count();
                        name = String::from_utf16_lossy(std::slice::from_raw_parts(w, len));
                        LocalFree(w.cast());
                    }
                    let mut m: *mut c_void = std::ptr::null_mut();
                    let mut buf = [0u16; 512];
                    let mut len = 0;
                    if GetModuleHandleExW(6, start, &mut m) != 0 { len = GetModuleFileNameW(m, buf.as_mut_ptr(), 512); }
                    println!("DIAG {tag} NEW THREAD {} name={name:?} start={start:?} in {}+{:#x}", t.tid,
                        String::from_utf16_lossy(&buf[..len as usize]), (start as usize).wrapping_sub(m as usize));
                    CloseHandle(h);
                }
            }
            more = Thread32Next(snap, &mut t);
        }
        CloseHandle(snap);
        for old in tids.iter().filter(|t| **t != 0 && !now.contains(t)) { println!("DIAG {tag} ended thread {old}"); }
        *tids = now;
        // PROCESS_MEMORY_COUNTERS_EX as usizes: [2] working set, [9] private bytes.
        let mut mem = [0usize; 10];
        mem[0] = 80;
        K32GetProcessMemoryInfo(GetCurrentProcess(), mem.as_mut_ptr(), 80);
        println!("DIAG {tag} threads={n} heap_bytes={heap_bytes} heap_blocks={heap_blocks} private_bytes={} working_set={}", mem[9], mem[2]);
    }
}
