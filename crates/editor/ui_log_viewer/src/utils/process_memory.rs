//! The process's own address space, summarised by region type and protection.
//!
//! The heap tracker sees only what goes through Rust's allocator. A process
//! that "uses 12 GB" can be mostly driver-mapped GPU memory, which never does;
//! this is the view that says so. On Windows the walk is `VirtualQuery` over the
//! whole address space (what VMMap does); elsewhere it is empty.

/// What backs a committed region.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegionKind {
    /// Allocated by the process or a driver (heap, `VirtualAlloc`, GPU memory).
    Private,
    /// A mapped file or shared section.
    Mapped,
    /// A loaded executable or library.
    Image,
}

impl RegionKind {
    pub fn label(self) -> &'static str {
        match self {
            RegionKind::Private => "Private",
            RegionKind::Mapped => "Mapped",
            RegionKind::Image => "Image",
        }
    }
}

/// One committed region as the OS reports it.
#[derive(Clone, Copy, Debug)]
pub struct RawRegion {
    pub base: usize,
    pub bytes: u64,
    pub kind: RegionKind,
    /// Win32 `PAGE_*` protection flags.
    pub protect: u32,
}

const PAGE_NOACCESS: u32 = 0x01;
const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE: u32 = 0x10;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
const PAGE_GUARD: u32 = 0x100;
const PAGE_NOCACHE: u32 = 0x200;
const PAGE_WRITECOMBINE: u32 = 0x400;

/// Write-combined memory is how GPU-visible memory (VRAM windows, upload
/// heaps) appears in the process: ordinary heap is never write-combined.
pub fn is_write_combined(protect: u32) -> bool {
    protect & PAGE_WRITECOMBINE != 0
}

/// A short human description of Win32 protection flags.
pub fn describe_protection(protect: u32) -> String {
    let base = match protect & 0xFF {
        PAGE_NOACCESS => "no access",
        PAGE_READONLY => "read",
        PAGE_READWRITE => "read/write",
        PAGE_WRITECOPY => "copy-on-write",
        PAGE_EXECUTE => "execute",
        PAGE_EXECUTE_READ => "execute/read",
        PAGE_EXECUTE_READWRITE => "execute/read/write",
        PAGE_EXECUTE_WRITECOPY => "execute/copy-on-write",
        _ => "other",
    };
    let mut text = base.to_string();
    if protect & PAGE_GUARD != 0 {
        text.push_str(" +guard");
    }
    if protect & PAGE_NOCACHE != 0 {
        text.push_str(" +no-cache");
    }
    if protect & PAGE_WRITECOMBINE != 0 {
        text.push_str(" +write-combined (GPU-visible)");
    }
    text
}

/// Committed bytes of one kind and protection.
#[derive(Clone, Debug)]
pub struct RegionTotal {
    pub kind: RegionKind,
    pub protection: String,
    pub write_combined: bool,
    pub bytes: u64,
    pub regions: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ProcessMemory {
    pub totals: Vec<RegionTotal>,
    /// The largest committed regions, biggest first.
    pub largest: Vec<RawRegion>,
    pub committed: u64,
    pub private: u64,
    pub write_combined: u64,
}

/// Regions at least this big are listed individually.
pub const LARGE_REGION: u64 = 32 * 1024 * 1024;
const LARGEST_KEPT: usize = 64;

/// Summarise `regions`.
pub fn summarize(regions: impl IntoIterator<Item = RawRegion>) -> ProcessMemory {
    let mut totals: std::collections::HashMap<(RegionKind, u32), RegionTotal> = Default::default();
    let mut memory = ProcessMemory::default();
    for region in regions {
        memory.committed += region.bytes;
        if region.kind == RegionKind::Private {
            memory.private += region.bytes;
        }
        if is_write_combined(region.protect) {
            memory.write_combined += region.bytes;
        }
        if region.bytes >= LARGE_REGION {
            memory.largest.push(region);
        }
        let total = totals
            .entry((region.kind, region.protect))
            .or_insert_with(|| RegionTotal {
                kind: region.kind,
                protection: describe_protection(region.protect),
                write_combined: is_write_combined(region.protect),
                bytes: 0,
                regions: 0,
            });
        total.bytes += region.bytes;
        total.regions += 1;
    }
    memory.totals = totals.into_values().collect();
    memory
        .totals
        .sort_unstable_by_key(|entry| std::cmp::Reverse(entry.bytes));
    memory
        .largest
        .sort_unstable_by_key(|entry| std::cmp::Reverse(entry.bytes));
    memory.largest.truncate(LARGEST_KEPT);
    memory
}

/// Walk this process's address space. Blocking; call it off the UI thread.
#[cfg(windows)]
pub fn scan() -> ProcessMemory {
    use windows::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE,
    };

    let mut regions = Vec::new();
    let mut address = 0usize;
    loop {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is a valid out-buffer of the size passed.
        let written = unsafe {
            VirtualQuery(
                Some(address as *const _),
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if written == 0 {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        if info.State == MEM_COMMIT {
            let kind = match info.Type {
                MEM_PRIVATE => Some(RegionKind::Private),
                MEM_MAPPED => Some(RegionKind::Mapped),
                MEM_IMAGE => Some(RegionKind::Image),
                _ => None,
            };
            if let Some(kind) = kind {
                regions.push(RawRegion {
                    base,
                    bytes: size as u64,
                    kind,
                    protect: info.Protect.0,
                });
            }
        }
        match base.checked_add(size) {
            Some(next) if next > address => address = next,
            _ => break,
        }
    }
    summarize(regions)
}

#[cfg(not(windows))]
pub fn scan() -> ProcessMemory {
    ProcessMemory::default()
}

/// One committed region with how much of it is in physical memory.
#[derive(Clone, Debug)]
pub struct ResidentRegion {
    pub region: RawRegion,
    /// The `VirtualAlloc`/heap/section allocation the region belongs to.
    pub allocation_base: usize,
    /// Bytes of the region in the working set (in RAM now).
    pub resident: u64,
}

/// Where the process's committed and resident memory is, by what backs it.
///
/// The split that matters for "RAM much larger than VRAM": write-combined
/// private memory is GPU memory either way, but when it is *resident* it is
/// system RAM the graphics driver handed out (upload heaps, command buffers,
/// descriptor memory: Windows' "shared GPU memory"), and when it is not it is
/// a window onto video memory that costs no RAM.
#[derive(Clone, Debug, Default)]
pub struct Attribution {
    pub working_set: u64,
    pub private_bytes: u64,
    pub groups: Vec<AttributionGroup>,
    /// Allocations of system-RAM GPU memory, by size: (allocation bytes,
    /// how many, resident bytes of them). Equal sizes are one driver pool.
    pub gpu_system_allocations: Vec<(u64, usize, u64)>,
    /// The mapped files holding the most RAM: (name, committed, resident).
    pub mapped_files: Vec<(String, u64, u64)>,
}

#[derive(Clone, Debug)]
pub struct AttributionGroup {
    pub name: &'static str,
    pub committed: u64,
    pub resident: u64,
    pub regions: usize,
}

/// Group name of driver-allocated GPU memory that lives in system RAM.
pub const GPU_SYSTEM_RAM: &str = "GPU memory in system RAM (write-combined, resident)";
/// Group name of CPU windows onto video memory.
pub const VRAM_WINDOWS: &str = "Video memory windows (write-combined, not in RAM)";
/// Group name of heap and other private memory.
pub const HEAP: &str = "Heap and other private memory";
/// Group name of mapped files and sections.
pub const MAPPED: &str = "Mapped files and sections";
/// Group name of executables and libraries.
pub const IMAGES: &str = "Executables and libraries";

/// Sort `regions` into [`Attribution`] groups. A write-combined allocation
/// counts as system RAM when any of it is resident (the driver commits these
/// in whole and they are touched as written).
pub fn attribute(regions: &[ResidentRegion]) -> Attribution {
    let mut by_allocation: std::collections::HashMap<usize, (u64, u64)> = Default::default();
    for r in regions
        .iter()
        .filter(|r| r.region.kind == RegionKind::Private && is_write_combined(r.region.protect))
    {
        let entry = by_allocation.entry(r.allocation_base).or_default();
        entry.0 += r.region.bytes;
        entry.1 += r.resident;
    }
    let mut groups: Vec<AttributionGroup> = [GPU_SYSTEM_RAM, VRAM_WINDOWS, HEAP, MAPPED, IMAGES]
        .into_iter()
        .map(|name| AttributionGroup {
            name,
            committed: 0,
            resident: 0,
            regions: 0,
        })
        .collect();
    let mut mapped: std::collections::HashMap<usize, (u64, u64)> = Default::default();
    for r in regions {
        let group = match r.region.kind {
            RegionKind::Image => IMAGES,
            RegionKind::Mapped => {
                let entry = mapped.entry(r.allocation_base).or_default();
                entry.0 += r.region.bytes;
                entry.1 += r.resident;
                MAPPED
            }
            RegionKind::Private if is_write_combined(r.region.protect) => {
                if by_allocation
                    .get(&r.allocation_base)
                    .is_some_and(|a| a.1 > 0)
                {
                    GPU_SYSTEM_RAM
                } else {
                    VRAM_WINDOWS
                }
            }
            RegionKind::Private => HEAP,
        };
        let g = groups
            .iter_mut()
            .find(|g| g.name == group)
            .expect("every group is listed");
        g.committed += r.region.bytes;
        g.resident += r.resident;
        g.regions += 1;
    }
    let mut sizes: std::collections::BTreeMap<u64, (usize, u64)> = Default::default();
    for (bytes, resident) in by_allocation.values().filter(|a| a.1 > 0) {
        let entry = sizes.entry(*bytes).or_default();
        entry.0 += 1;
        entry.1 += resident;
    }
    let mut gpu_system_allocations: Vec<(u64, usize, u64)> = sizes
        .into_iter()
        .map(|(bytes, (count, resident))| (bytes, count, resident))
        .collect();
    gpu_system_allocations.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.2));
    let mut mapped_files: Vec<(usize, u64, u64)> = mapped
        .into_iter()
        .map(|(base, (committed, resident))| (base, committed, resident))
        .collect();
    mapped_files.sort_unstable_by(|a, b| b.2.cmp(&a.2).then(b.1.cmp(&a.1)));
    mapped_files.truncate(12);
    Attribution {
        groups,
        gpu_system_allocations,
        mapped_files: mapped_files
            .into_iter()
            .map(|(base, committed, resident)| (mapped_name(base), committed, resident))
            .collect(),
        ..Default::default()
    }
}

/// The pseudo handle of the current process (what `GetCurrentProcess` returns).
#[cfg(windows)]
fn current_process() -> windows::Win32::Foundation::HANDLE {
    windows::Win32::Foundation::HANDLE(-1isize as *mut core::ffi::c_void)
}

#[cfg(windows)]
fn mapped_name(base: usize) -> String {
    let mut name = [0u16; 512];
    // SAFETY: `name` is a valid out-buffer of the length passed.
    let len = unsafe {
        windows::Win32::System::ProcessStatus::GetMappedFileNameW(
            current_process(),
            base as *const _,
            &mut name,
        )
    } as usize;
    if len == 0 {
        "(unnamed section)".to_owned()
    } else {
        String::from_utf16_lossy(&name[..len.min(name.len())])
    }
}

#[cfg(not(windows))]
fn mapped_name(_base: usize) -> String {
    String::new()
}

/// Walk this process's address space and count, page by page, what is in
/// RAM (`QueryWorkingSetEx`). Blocking and a few hundred milliseconds for a
/// process of tens of GB: call it off the UI and frame threads, on request.
#[cfg(windows)]
pub fn scan_attribution() -> Attribution {
    use windows::Win32::System::Memory::{
        VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE,
    };
    use windows::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, K32QueryWorkingSetEx, PROCESS_MEMORY_COUNTERS,
        PROCESS_MEMORY_COUNTERS_EX,
    };

    const PAGE: usize = 4096;
    /// Pages asked about per call: 64 Ki entries, a 1 MiB buffer.
    const BATCH: usize = 64 * 1024;
    // One entry per page: (address, attributes); bit 0 of the attributes is
    // "valid" (in the working set). The layout of PSAPI_WORKING_SET_EX_INFORMATION.
    let mut query: Vec<[usize; 2]> = Vec::with_capacity(BATCH);
    let mut regions = Vec::new();
    let mut address = 0usize;
    loop {
        let mut info = MEMORY_BASIC_INFORMATION::default();
        // SAFETY: `info` is a valid out-buffer of the size passed.
        let written = unsafe {
            VirtualQuery(
                Some(address as *const _),
                &mut info,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if written == 0 {
            break;
        }
        let base = info.BaseAddress as usize;
        let size = info.RegionSize;
        let kind = match info.Type {
            MEM_PRIVATE => Some(RegionKind::Private),
            MEM_MAPPED => Some(RegionKind::Mapped),
            MEM_IMAGE => Some(RegionKind::Image),
            _ => None,
        };
        if let (true, Some(kind)) = (info.State == MEM_COMMIT, kind) {
            let mut resident_pages = 0u64;
            let pages = size / PAGE;
            let mut page = 0;
            while page < pages {
                let n = BATCH.min(pages - page);
                query.clear();
                query.extend((0..n).map(|i| [base + (page + i) * PAGE, 0]));
                // SAFETY: `query` holds `n` entries of the documented layout
                // (two pointer-sized words); the call writes only within them.
                let ok = unsafe {
                    K32QueryWorkingSetEx(
                        current_process(),
                        query.as_mut_ptr().cast(),
                        (n * std::mem::size_of::<[usize; 2]>()) as u32,
                    )
                };
                if ok.as_bool() {
                    resident_pages += query.iter().filter(|e| e[1] & 1 != 0).count() as u64;
                }
                page += n;
            }
            regions.push(ResidentRegion {
                region: RawRegion {
                    base,
                    bytes: size as u64,
                    kind,
                    protect: info.Protect.0,
                },
                allocation_base: info.AllocationBase as usize,
                resident: resident_pages * PAGE as u64,
            });
        }
        match base.checked_add(size) {
            Some(next) if next > address => address = next,
            _ => break,
        }
    }
    let mut attribution = attribute(&regions);
    let mut counters = PROCESS_MEMORY_COUNTERS_EX {
        cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
        ..Default::default()
    };
    // SAFETY: `counters` is a PROCESS_MEMORY_COUNTERS_EX whose `cb` says so;
    // the call writes within it.
    let ok = unsafe {
        K32GetProcessMemoryInfo(
            current_process(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            counters.cb,
        )
    };
    if ok.as_bool() {
        attribution.working_set = counters.WorkingSetSize as u64;
        attribution.private_bytes = counters.PrivateUsage as u64;
    }
    attribution
}

#[cfg(not(windows))]
pub fn scan_attribution() -> Attribution {
    Attribution::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn write_combined_regions_are_counted_apart_from_heap() {
        let memory = summarize([
            RawRegion {
                base: 0x1000,
                bytes: 256 * MB,
                kind: RegionKind::Private,
                protect: 0x404,
            },
            RawRegion {
                base: 0x2000,
                bytes: 64 * MB,
                kind: RegionKind::Private,
                protect: 0x04,
            },
            RawRegion {
                base: 0x3000,
                bytes: 4 * MB,
                kind: RegionKind::Image,
                protect: 0x20,
            },
        ]);
        assert_eq!(memory.committed, 324 * MB);
        assert_eq!(memory.private, 320 * MB);
        assert_eq!(memory.write_combined, 256 * MB);
        assert_eq!(memory.largest.len(), 2, "only regions of 32 MB or more");
        assert_eq!(memory.largest[0].bytes, 256 * MB);
        assert!(memory.totals[0].write_combined);
    }

    #[test]
    fn resident_write_combined_memory_is_system_ram_and_the_rest_is_a_vram_window() {
        let region = |base, bytes, kind, protect, allocation_base, resident| ResidentRegion {
            region: RawRegion {
                base,
                bytes,
                kind,
                protect,
            },
            allocation_base,
            resident,
        };
        let regions = [
            // Two 32 MiB driver blocks in RAM, one 256 MiB VRAM window.
            region(
                0x1000_0000,
                32 * MB,
                RegionKind::Private,
                0x404,
                0x1000_0000,
                32 * MB,
            ),
            region(
                0x2000_0000,
                32 * MB,
                RegionKind::Private,
                0x404,
                0x2000_0000,
                30 * MB,
            ),
            region(
                0x3000_0000,
                256 * MB,
                RegionKind::Private,
                0x404,
                0x3000_0000,
                0,
            ),
            // Heap split over two regions of one allocation.
            region(
                0x4000_0000,
                8 * MB,
                RegionKind::Private,
                0x04,
                0x4000_0000,
                8 * MB,
            ),
            region(
                0x4080_0000,
                8 * MB,
                RegionKind::Private,
                0x04,
                0x4000_0000,
                2 * MB,
            ),
            region(
                0x5000_0000,
                4 * MB,
                RegionKind::Image,
                0x20,
                0x5000_0000,
                MB,
            ),
        ];
        let a = attribute(&regions);
        let group = |name| a.groups.iter().find(|g| g.name == name).unwrap();
        assert_eq!(group(GPU_SYSTEM_RAM).resident, 62 * MB);
        assert_eq!(group(GPU_SYSTEM_RAM).committed, 64 * MB);
        assert_eq!(group(VRAM_WINDOWS).committed, 256 * MB);
        assert_eq!(group(VRAM_WINDOWS).resident, 0);
        assert_eq!(group(HEAP).resident, 10 * MB);
        assert_eq!(group(IMAGES).resident, MB);
        assert_eq!(a.gpu_system_allocations, vec![(32 * MB, 2, 62 * MB)]);
    }

    #[test]
    fn protection_flags_read_as_words() {
        assert_eq!(describe_protection(0x04), "read/write");
        assert!(describe_protection(0x404).contains("write-combined"));
        assert!(describe_protection(0x104).contains("guard"));
    }

    #[cfg(windows)]
    #[test]
    fn scanning_this_process_finds_committed_memory() {
        let block = vec![1u8; 8 * 1024 * 1024];
        let memory = scan();
        assert!(memory.committed > block.len() as u64);
        assert!(memory.private > 0);
        std::hint::black_box(&block);
    }
}
