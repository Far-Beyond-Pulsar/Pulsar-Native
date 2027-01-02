//! The most memory this process has held.
//!
//! The resident peak is the operating system's own high-water mark, so nothing
//! between two readings is missed. The video peaks are of the allocator
//! reports that were read ([`super::vram::snapshot`]: the GPU memory report,
//! the VRAM Map, the memory tools), so an allocation made and freed between two
//! reports is not in them. A profiler recording that captures memory follows
//! every frame instead ([`super::vram_capture`]).
//!
//! Metal gives no allocator report. There each snapshot asks the card how much
//! it holds for this process, and that one figure counts for both video peaks.

use std::sync::atomic::{AtomicU64, Ordering};

static VIDEO_ALLOCATED: AtomicU64 = AtomicU64::new(0);
static VIDEO_RESERVED: AtomicU64 = AtomicU64::new(0);

/// Bytes, since the process started.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryPeaks {
    /// Most memory in RAM at once; `None` where the system does not say.
    pub resident: Option<u64>,
    /// Most video memory covered by allocations in any report read.
    pub video_allocated: u64,
    /// Most video memory the driver blocks held in any report read.
    pub video_reserved: u64,
}

impl MemoryPeaks {
    /// For a log line: `process peaks (GB): resident 3.10, GPU allocated 2.00,
    /// GPU reserved 2.50`.
    pub fn line(&self) -> String {
        let gb = |bytes: u64| bytes as f64 / f64::from(1u32 << 30);
        let resident = self
            .resident
            .map_or_else(|| "unknown".to_owned(), |bytes| format!("{:.2}", gb(bytes)));
        format!(
            "process peaks (GB): resident {resident}, GPU allocated {:.2}, GPU reserved {:.2}",
            gb(self.video_allocated),
            gb(self.video_reserved),
        )
    }
}

pub(super) fn note_video(allocated: u64, reserved: u64) {
    VIDEO_ALLOCATED.fetch_max(allocated, Ordering::Relaxed);
    VIDEO_RESERVED.fetch_max(reserved, Ordering::Relaxed);
}

/// Bytes the card of a Metal device holds for this process; `None` for a
/// device of another graphics API.
#[cfg(target_vendor = "apple")]
pub(super) fn metal_allocated(device: &wgpu::Device) -> Option<u64> {
    use objc2_metal::MTLDevice as _;
    // SAFETY: the guard is only read from, on a device `device` keeps alive.
    let hal = unsafe { device.as_hal::<wgpu::hal::api::Metal>() }?;
    Some(hal.raw_device().currentAllocatedSize() as u64)
}

#[cfg(not(target_vendor = "apple"))]
pub(super) fn metal_allocated(_device: &wgpu::Device) -> Option<u64> {
    None
}

pub fn read() -> MemoryPeaks {
    MemoryPeaks {
        resident: peak_resident_bytes(),
        video_allocated: VIDEO_ALLOCATED.load(Ordering::Relaxed),
        video_reserved: VIDEO_RESERVED.load(Ordering::Relaxed),
    }
}

#[cfg(windows)]
fn peak_resident_bytes() -> Option<u64> {
    use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::Threading::GetCurrentProcess;
    let mut counters = PROCESS_MEMORY_COUNTERS::default();
    let size = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: the pseudo handle needs no closing, and `counters` is a live
    // struct of the size passed.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    ok.as_bool().then_some(counters.PeakWorkingSetSize as u64)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn peak_resident_bytes() -> Option<u64> {
    // SAFETY: an all-zero `rusage` is a valid one.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    // SAFETY: `usage` is a live struct for the call to write.
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return None;
    }
    // macOS counts in bytes, Linux in KiB.
    let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
    Some(usage.ru_maxrss as u64 * unit)
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn peak_resident_bytes() -> Option<u64> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[test]
    fn the_resident_peak_keeps_what_was_held_and_freed() {
        const HELD: usize = 256 << 20;
        let before = read().resident.unwrap();
        let held = std::hint::black_box(vec![1u8; HELD]);
        drop(held);
        let after = read().resident.unwrap();
        assert!(after >= before.max(HELD as u64), "{before} then {after}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_metal_snapshot_counts_what_the_card_holds() {
        const HELD: u64 = 64 << 20;
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let _held = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("peak test"),
            size: HELD,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        assert!(metal_allocated(&device).unwrap() >= HELD);

        let _watch = super::super::device_loss::DeviceLoss::watch(&device);
        super::super::vram::snapshot(false);
        let peaks = read();
        assert!(peaks.video_allocated >= HELD);
        assert!(peaks.video_reserved >= HELD);
    }

    #[test]
    fn a_video_peak_does_not_fall() {
        note_video(3 << 30, 4 << 30);
        note_video(1 << 30, 2 << 30);
        let peaks = read();
        assert!(peaks.video_allocated >= 3 << 30);
        assert!(peaks.video_reserved >= 4 << 30);
        assert!(peaks.line().contains("GPU allocated"), "{}", peaks.line());
    }
}
