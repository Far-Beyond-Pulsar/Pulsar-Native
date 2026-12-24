//! Placing GPU timestamps on the wall clock the profiler records in.
//!
//! wgpu exposes no calibration, but its Vulkan backend opens devices through a
//! callback that may add extensions (`open_with_callback`; `Adapter::open` is
//! that call with none), so engine devices are opened with
//! `VK_EXT_calibrated_timestamps` where the adapter has it. A calibration is
//! one reading of the GPU timestamp counter and the CPU's performance counter
//! taken together, with the driver's bound on how far apart they can be.
//!
//! On DX12 the command queue gives the same pair itself
//! (`GetClockCalibration`), whoever opened the device.
//!
//! Elsewhere (Metal, a Vulkan driver without the extension, a Vulkan device
//! the engine did not open) there is no calibration: only a pass's duration is
//! known, and the viewer draws such passes as of unknown position.

use crate::clock::Instant;
use std::time::Duration;

use parking_lot::Mutex;

/// How long a reading is reused: the clocks drift by parts per million.
const REUSE: Duration = Duration::from_millis(250);

/// One moment read on both clocks.
#[derive(Clone, Copy, Debug)]
pub struct Calibration {
    /// The GPU's timestamp counter.
    pub gpu_ticks: u64,
    /// The same moment on the wall clock, nanoseconds since the Unix epoch.
    pub unix_ns: u64,
    /// The driver's bound on the two readings' distance.
    pub deviation_ns: u64,
}

impl Calibration {
    /// The wall-clock time of a GPU timestamp, `period_ns` per tick.
    pub fn unix_of(&self, ticks: u64, period_ns: f32) -> u64 {
        let delta = ticks.wrapping_sub(self.gpu_ticks) as i64;
        let ns = (delta as f64 * f64::from(period_ns)) as i64;
        self.unix_ns.saturating_add_signed(ns)
    }
}

/// Reading the CPU clock the GPU clocks are paired with.
#[cfg(any(windows, target_os = "linux"))]
mod host {
    /// The host clock in the calibration's units, and nanoseconds per unit.
    #[cfg(windows)]
    pub(super) fn host_now() -> (u64, f64) {
        #[link(name = "kernel32")]
        extern "system" {
            fn QueryPerformanceCounter(count: *mut i64) -> i32;
            fn QueryPerformanceFrequency(frequency: *mut i64) -> i32;
        }
        let (mut count, mut frequency) = (0i64, 0i64);
        // SAFETY: both take a pointer to a live i64.
        unsafe {
            QueryPerformanceCounter(&mut count);
            QueryPerformanceFrequency(&mut frequency);
        }
        (count as u64, 1.0e9 / frequency.max(1) as f64)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn host_now() -> (u64, f64) {
        let mut ts = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: a live timespec.
        unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
        (ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64, 1.0)
    }

    /// The host clock and the wall clock at one moment: the wall clock is read
    /// between two host readings, whose distance bounds the pairing's error
    /// (returned in nanoseconds). The tightest of a few tries is kept, so a
    /// preemption or a first call's loading does not end up in the offset.
    pub(super) fn host_and_wall() -> (u64, u64, u64) {
        let mut best: Option<(u64, u64, u64)> = None;
        for _ in 0..4 {
            let (before, ns_per_unit) = host_now();
            let unix = profiling::now_ns();
            let (after, _) = host_now();
            let spread = (after.saturating_sub(before) as f64 * ns_per_unit) as u64;
            if best.is_none_or(|b| spread < b.2) {
                best = Some((before + after.saturating_sub(before) / 2, unix, spread));
            }
            if spread < 2_000 {
                break;
            }
        }
        best.expect("at least one reading")
    }
}

#[cfg(windows)]
mod dx12 {
    use super::*;
    use wgpu::hal::api::Dx12;

    /// `ID3D12CommandQueue::GetClockCalibration` reads the queue's timestamp
    /// counter and the performance counter at one moment. Cheap enough to take
    /// for every GPU frame published, so nothing is kept between calls.
    pub(super) fn calibrate(queue: &wgpu::Queue) -> Option<Calibration> {
        // SAFETY: the guard is only used to read the queue's clocks.
        let hal = unsafe { queue.as_hal::<Dx12>() }?;
        let (mut gpu_ticks, mut cpu_ticks) = (0u64, 0u64);
        let (before, ns_per_unit) = host::host_now();
        // SAFETY: two live u64s to write into.
        let read = unsafe {
            hal.as_raw()
                .GetClockCalibration(&mut gpu_ticks, &mut cpu_ticks)
        };
        let (after, _) = host::host_now();
        if let Err(e) = read {
            tracing::warn!("GPU clock calibration failed: {e}");
            return None;
        }
        let (paired, unix, spread_ns) = host::host_and_wall();
        let since = (paired.saturating_sub(cpu_ticks) as f64 * ns_per_unit) as u64;
        Some(Calibration {
            gpu_ticks,
            unix_ns: unix.saturating_sub(since),
            // The driver states no bound: the call itself bounds how far apart
            // its two readings can be.
            deviation_ns: (after.saturating_sub(before) as f64 * ns_per_unit) as u64 + spread_ns,
        })
    }
}

#[cfg(any(windows, target_os = "linux"))]
mod vulkan {
    use super::*;
    use ash::vk;
    use wgpu::hal::api::Vulkan;

    struct Clock {
        /// Keeps the Vulkan device alive for as long as `functions` may be
        /// called on it.
        device: wgpu::Device,
        functions: ash::ext::calibrated_timestamps::Device,
        last: Option<(Instant, Calibration)>,
        failed: bool,
    }

    static CLOCKS: Mutex<Vec<Clock>> = Mutex::new(Vec::new());

    #[cfg(windows)]
    const HOST_DOMAIN: vk::TimeDomainEXT = vk::TimeDomainEXT::QUERY_PERFORMANCE_COUNTER;
    #[cfg(target_os = "linux")]
    const HOST_DOMAIN: vk::TimeDomainEXT = vk::TimeDomainEXT::CLOCK_MONOTONIC;

    /// Open `adapter`'s device with the extension. `None` when it cannot have
    /// it, so the caller opens the device the ordinary way.
    pub(super) fn request_device(
        adapter: &wgpu::Adapter,
        desc: &wgpu::DeviceDescriptor<'_>,
    ) -> Option<(wgpu::Device, wgpu::Queue)> {
        let extension = ash::ext::calibrated_timestamps::NAME;
        // SAFETY: the guard is only read from, and the device it opens is
        // created from this adapter and handed straight to wgpu.
        let (open, functions) = unsafe {
            let hal = adapter.as_hal::<Vulkan>()?;
            if !hal
                .physical_device_capabilities()
                .supports_extension(extension)
            {
                return None;
            }
            let open = hal.open_with_callback(
                desc.required_features,
                &desc.required_limits,
                &desc.memory_hints,
                Some(Box::new(move |args| args.extensions.push(extension))),
            );
            let open = match open {
                Ok(open) => open,
                Err(e) => {
                    tracing::warn!(
                        "GPU clock calibration unavailable: opening the device failed: {e}"
                    );
                    return None;
                }
            };
            let functions = ash::ext::calibrated_timestamps::Device::new(
                open.device.shared_instance().raw_instance(),
                open.device.raw_device(),
            );
            (open, functions)
        };
        // SAFETY: `open` came from this adapter with `desc`'s features and
        // limits.
        match unsafe { adapter.create_device_from_hal::<Vulkan>(open, desc) } {
            Ok((device, queue)) => {
                remember(device.clone(), functions);
                Some((device, queue))
            }
            Err(e) => {
                tracing::warn!("GPU clock calibration unavailable: {e}");
                None
            }
        }
    }

    /// Calibrate a device someone else opened (OpenXR's), if it was opened
    /// with the extension.
    pub(super) fn adopt(device: &wgpu::Device) -> bool {
        let extension = ash::ext::calibrated_timestamps::NAME;
        // SAFETY: the guard is only read from; `functions` are called only
        // while the `Clock` keeps the device alive.
        let functions = unsafe {
            let Some(hal) = device.as_hal::<Vulkan>() else {
                return false;
            };
            if !hal.enabled_device_extensions().contains(&extension) {
                return false;
            }
            ash::ext::calibrated_timestamps::Device::new(
                hal.shared_instance().raw_instance(),
                hal.raw_device(),
            )
        };
        remember(device.clone(), functions);
        true
    }

    fn remember(device: wgpu::Device, functions: ash::ext::calibrated_timestamps::Device) {
        CLOCKS.lock().push(Clock {
            device,
            functions,
            last: None,
            failed: false,
        });
    }

    pub(super) fn forget(device: &wgpu::Device) {
        CLOCKS.lock().retain(|clock| clock.device != *device);
    }

    pub(super) fn calibrate(device: &wgpu::Device) -> Option<Calibration> {
        let mut clocks = CLOCKS.lock();
        let clock = clocks.iter_mut().find(|c| c.device == *device)?;
        if clock.failed {
            return None;
        }
        if let Some((at, calibration)) = clock.last {
            if at.elapsed() < REUSE {
                return Some(calibration);
            }
        }
        let infos = [
            vk::CalibratedTimestampInfoEXT::default().time_domain(vk::TimeDomainEXT::DEVICE),
            vk::CalibratedTimestampInfoEXT::default().time_domain(HOST_DOMAIN),
        ];
        // SAFETY: the extension was enabled on this device, which `clock`
        // keeps alive.
        let read = unsafe { clock.functions.get_calibrated_timestamps(&infos) };
        let (stamps, deviation_ns) = match read {
            Ok(read) => read,
            Err(e) => {
                // A driver that refuses the host clock refuses it every time.
                tracing::warn!("GPU clock calibration failed: {e:?}");
                clock.failed = true;
                return None;
            }
        };
        let (paired, unix, spread_ns) = host::host_and_wall();
        let (_, ns_per_unit) = host::host_now();
        let since = ((paired.saturating_sub(stamps[1])) as f64 * ns_per_unit) as u64;
        let calibration = Calibration {
            gpu_ticks: stamps[0],
            unix_ns: unix.saturating_sub(since),
            deviation_ns: deviation_ns + spread_ns,
        };
        clock.last = Some((Instant::now(), calibration));
        Some(calibration)
    }
}

/// Open the engine's device, with calibration where the adapter allows it.
pub fn request_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(opened) = vulkan::request_device(adapter, desc) {
        tracing::info!("Engine device: GPU timestamps can be calibrated to the profiler's clock");
        return Ok(opened);
    }
    pollster::block_on(adapter.request_device(desc))
}

/// The Vulkan device extensions calibration wants. A host that opens the
/// engine's device itself (through OpenXR) enables those the GPU has, then
/// calls [`adopt`].
pub fn vulkan_extensions() -> &'static [&'static std::ffi::CStr] {
    #[cfg(any(windows, target_os = "linux"))]
    {
        const WANTED: &[&std::ffi::CStr] = &[ash::ext::calibrated_timestamps::NAME];
        WANTED
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        &[]
    }
}

/// Calibrate a device opened elsewhere with [`vulkan_extensions`]. `false`
/// when it cannot be.
pub fn adopt(device: &wgpu::Device) -> bool {
    #[cfg(any(windows, target_os = "linux"))]
    {
        vulkan::adopt(device)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = device;
        false
    }
}

/// The profiler's wall-clock time of a reading of the host clock calibration
/// pairs GPU clocks with (`QueryPerformanceCounter` on Windows,
/// `CLOCK_MONOTONIC` nanoseconds on Linux): for other sources of such
/// readings, as a headset runtime is.
#[cfg(any(windows, target_os = "linux"))]
pub fn unix_of_host_counter(counter: u64) -> u64 {
    let (_, ns_per_unit) = host::host_now();
    let (paired, unix, _) = host::host_and_wall();
    // Either side of the pairing: a predicted time lies in the future.
    let offset = (counter.wrapping_sub(paired) as i64) as f64 * ns_per_unit;
    unix.saturating_add_signed(offset as i64)
}

/// Let go of a lost device: its calibration holds a handle that would keep the
/// device, and what it allocated, alive.
pub fn forget(device: &wgpu::Device) {
    #[cfg(any(windows, target_os = "linux"))]
    vulkan::forget(device);
    #[cfg(not(any(windows, target_os = "linux")))]
    let _ = device;
}

/// This moment on both clocks: a DX12 queue's own, or that of a Vulkan device
/// [`request_device`] opened with calibration. `None` otherwise.
pub fn calibrate(device: &wgpu::Device, queue: &wgpu::Queue) -> Option<Calibration> {
    #[cfg(windows)]
    if let Some(calibration) = dx12::calibrate(queue) {
        return Some(calibration);
    }
    #[cfg(not(windows))]
    let _ = queue;
    #[cfg(any(windows, target_os = "linux"))]
    {
        vulkan::calibrate(device)
    }
    #[cfg(not(any(windows, target_os = "linux")))]
    {
        let _ = device;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticks_map_to_wall_time_both_ways_round_the_reading() {
        let c = Calibration {
            gpu_ticks: 1_000,
            unix_ns: 5_000_000,
            deviation_ns: 10,
        };
        assert_eq!(c.unix_of(1_000, 2.0), 5_000_000);
        assert_eq!(c.unix_of(1_500, 2.0), 5_001_000);
        assert_eq!(c.unix_of(500, 2.0), 4_999_000);
    }

    /// On a real adapter: the device opens, and a timestamp written on the
    /// GPU between two CPU readings maps between them (run by hand:
    /// `--ignored --nocapture`).
    #[test]
    #[ignore = "needs a Vulkan GPU"]
    fn a_vulkan_gpu_timestamp_lands_between_the_cpu_readings_around_it() {
        lands_between(wgpu::Backends::VULKAN);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "needs a DX12 GPU"]
    fn a_dx12_gpu_timestamp_lands_between_the_cpu_readings_around_it() {
        lands_between(wgpu::Backends::DX12);
    }

    fn lands_between(backends: wgpu::Backends) {
        let mut descriptor = helio_core::wgpu_instance_descriptor();
        descriptor.backends = backends;
        let instance = wgpu::Instance::new(descriptor);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
        println!("adapter {:?}", adapter.get_info().backend);
        let (device, queue) = request_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                required_features: wgpu::Features::TIMESTAMP_QUERY
                    | wgpu::Features::TIMESTAMP_QUERY_INSIDE_ENCODERS,
                required_limits: adapter.limits(),
                ..Default::default()
            },
        )
        .unwrap();
        let queries = device.create_query_set(&wgpu::QuerySetDescriptor {
            label: None,
            ty: wgpu::QueryType::Timestamp,
            count: 1,
        });
        let resolve = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: wgpu::BufferUsages::QUERY_RESOLVE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: 8,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        assert!(calibrate(&device, &queue).is_some(), "a calibration");
        for _ in 0..5 {
            std::thread::sleep(Duration::from_millis(20));
            let before = profiling::now_ns();
            let mut encoder = device.create_command_encoder(&Default::default());
            encoder.write_timestamp(&queries, 0);
            encoder.resolve_query_set(&queries, 0..1, &resolve, 0);
            encoder.copy_buffer_to_buffer(&resolve, 0, &read, 0, 8);
            queue.submit([encoder.finish()]);
            read.slice(..)
                .map_async(wgpu::MapMode::Read, |r| r.unwrap());
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            let after = profiling::now_ns();
            let ticks = u64::from_le_bytes(
                read.slice(..).get_mapped_range().unwrap()[..8]
                    .try_into()
                    .unwrap(),
            );
            read.unmap();
            let at = calibrate(&device, &queue)
                .unwrap()
                .unix_of(ticks, queue.get_timestamp_period());
            println!(
                "submit {:.3} ms before, done {:.3} ms after the GPU timestamp (deviation bound {} ns)",
                (at as i64 - before as i64) as f64 / 1.0e6,
                (after as i64 - at as i64) as f64 / 1.0e6,
                calibrate(&device, &queue).unwrap().deviation_ns
            );
            // 100 us of slack for the clocks' own jitter.
            assert!(at + 100_000 >= before, "{at} before {before}");
            assert!(at <= after + 100_000, "{at} after {after}");
        }
    }
}
