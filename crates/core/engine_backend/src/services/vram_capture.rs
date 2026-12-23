//! Video memory per frame for a profiler recording that asked for it
//! (`profiling::memory_capture`).
//!
//! wgpu reports no event when an allocation is made or freed, so the capture
//! watches each engine device's byte and object counters (a few atomic
//! reads) where a frame ends. Only when they moved does a sampler thread read
//! the allocator report and compare it with the last one: what appeared is
//! recorded as an allocation, what is gone as a free, each with its owner and
//! label, stamped with the frame end that asked. Comparing thousands of
//! allocations takes milliseconds, which no frame thread may spend. The first
//! sample of a recording records every live allocation as the baseline.
//!
//! What it cannot see: an allocation made and freed between two reports, and
//! a swap of two allocations that leaves every counter as it was (the report
//! is also read once every [`RESYNC_EVERY`] frame ends, which catches the swap
//! late). Neither changes what is live at a frame's end by much; the viewer
//! says so. A report that cannot keep up with the changes covers several
//! frames at once, so its records carry the latest frame end.
//!
//! Call [`sample_frame`] where a process ends a frame. Nothing runs while no
//! recording asks for memory.

use crate::clock::Instant;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use profiling::records::{AllocKind, AllocRecord, MemorySample, Record};

/// Frame ends between two unconditional reports.
const RESYNC_EVERY: u32 = 240;
/// The sampler reads at most one report per this long.
const MIN_INTERVAL: Duration = Duration::from_millis(8);
/// How often the idle sampler checks whether the recording is over.
const IDLE_CHECK: Duration = Duration::from_millis(100);

/// What the frame threads last saw, to know when to ask for a report.
#[derive(Default)]
struct Watch {
    counters: Vec<[isize; 4]>,
    frames: u32,
}

#[derive(Default)]
struct Request {
    /// The latest frame end asking, in recording time; `None` when served.
    at_ns: Option<u64>,
    /// A sampler thread is running.
    running: bool,
}

static WATCH: Mutex<Option<Watch>> = Mutex::new(None);
static REQUEST: Mutex<Request> = Mutex::new(Request {
    at_ns: None,
    running: false,
});
static WAKE: Condvar = Condvar::new();
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn wanted() -> bool {
    profiling::memory_capture() && profiling::is_profiling_enabled()
}

fn counters_of(device: &wgpu::Device) -> [isize; 4] {
    let hal = device.get_internal_counters().hal;
    [
        hal.buffer_memory.read(),
        hal.texture_memory.read(),
        hal.acceleration_structure_memory.read(),
        hal.memory_allocations.read() + hal.buffers.read() + hal.textures.read(),
    ]
}

/// Ask for this moment's video memory if a recording wants it and anything
/// was allocated or freed. One atomic load when no recording does; a few
/// counter reads per device when one does.
pub fn sample_frame() {
    if !wanted() {
        if ACTIVE.swap(false, Ordering::Relaxed) {
            *WATCH.lock() = None;
            WAKE.notify_all();
        }
        return;
    }
    // Another thread watching now covers this frame end too.
    let Some(mut slot) = WATCH.try_lock() else {
        return;
    };
    ACTIVE.store(true, Ordering::Relaxed);
    let first = slot.is_none();
    let watch = slot.get_or_insert_with(Watch::default);
    watch.frames = watch.frames.wrapping_add(1);
    let counters: Vec<[isize; 4]> = super::device_loss::watched_devices()
        .iter()
        .map(counters_of)
        .collect();
    if !first && counters == watch.counters && watch.frames % RESYNC_EVERY != 0 {
        return;
    }
    watch.counters = counters;
    drop(slot);
    let mut request = REQUEST.lock();
    request.at_ns = Some(profiling::now_ns());
    if !request.running {
        let started = editor_task_queue::spawn_thread(
            editor_task_queue::ThreadSpec::new(
                "profiler video memory",
                editor_task_queue::ThreadRole::Io,
            )
            .owner("engine_backend"),
            sampler,
        );
        match started {
            Ok(_) => request.running = true,
            Err(e) => tracing::warn!("profiler: no video memory sampler: {e}"),
        }
    }
    WAKE.notify_all();
}

/// The sampler thread: one report per request, until the recording ends.
fn sampler() {
    let mut capture = Capture::default();
    loop {
        let at_ns = {
            let mut request = REQUEST.lock();
            loop {
                if !wanted() {
                    request.running = false;
                    request.at_ns = None;
                    return;
                }
                if let Some(at) = request.at_ns.take() {
                    break at;
                }
                WAKE.wait_for(&mut request, IDLE_CHECK);
            }
        };
        let started = Instant::now();
        capture.sample(at_ns);
        std::thread::sleep(MIN_INTERVAL.saturating_sub(started.elapsed()));
    }
}

/// An allocation's identity in a report, which has no ids of its own. Equal
/// names are told apart by hash; a collision between names of one size at one
/// offset would only merge two identical-looking records.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    offset: u64,
    size: u64,
    name: u64,
}

struct Slot {
    /// The allocator's name (owner and label).
    name: Box<str>,
    /// Several memory blocks can hold equal allocations.
    ids: Vec<u64>,
    /// How many of `ids` the report being compared has shown.
    matched: usize,
}

#[derive(Default)]
struct DeviceState {
    live: HashMap<Key, Slot>,
    allocated: u64,
    reserved: u64,
    owners: HashMap<String, u64>,
    read_once: bool,
}

#[derive(Default)]
struct Capture {
    devices: Vec<DeviceState>,
    next_id: u64,
}

impl Capture {
    fn sample(&mut self, t_ns: u64) {
        profiling::profile_scope!("profiler: sample video memory");
        let devices = super::device_loss::watched_devices();
        self.devices
            .resize_with(devices.len(), DeviceState::default);
        let process_id = std::process::id();
        let mut changed = false;
        for (state, device) in self.devices.iter_mut().zip(&devices) {
            let Some(report) = device.generate_allocator_report() else {
                continue;
            };
            let kind = if state.read_once {
                AllocKind::Alloc
            } else {
                AllocKind::Baseline
            };
            changed |= apply(
                state,
                &report,
                &mut self.next_id,
                kind,
                |kind, id, size, owner, label| {
                    profiling::submit_record(Record::Alloc(AllocRecord {
                        t_ns,
                        process_id,
                        kind,
                        id,
                        size,
                        owner: owner.to_owned(),
                        label: label.to_owned(),
                    }));
                },
            );
            state.read_once = true;
        }
        if !changed {
            return;
        }
        let mut owners: HashMap<&str, u64> = HashMap::new();
        for state in &self.devices {
            for (owner, bytes) in &state.owners {
                *owners.entry(owner.as_str()).or_default() += bytes;
            }
        }
        profiling::submit_record(Record::Memory(MemorySample {
            t_ns,
            process_id,
            video_allocated: Some(self.devices.iter().map(|d| d.allocated).sum()),
            video_reserved: Some(self.devices.iter().map(|d| d.reserved).sum()),
            process_private: None,
            owners: owners
                .into_iter()
                .map(|(owner, bytes)| (owner.to_owned(), bytes))
                .collect(),
        }));
    }
}

fn split(name: &str) -> (&str, &str) {
    let (owner, label) = wgpu::wgt::allocation_owner::split(name);
    (owner.unwrap_or(super::vram::UNSCOPED), label)
}

/// Compare `report` with what `state` holds, emitting what appeared (as
/// `new_kind`) and what is gone. Returns whether anything changed. Entries
/// that stayed cost no allocation.
fn apply(
    state: &mut DeviceState,
    report: &wgpu::AllocatorReport,
    next_id: &mut u64,
    new_kind: AllocKind,
    mut emit: impl FnMut(AllocKind, u64, u64, &str, &str),
) -> bool {
    state.allocated = report.total_allocated_bytes;
    state.reserved = report.total_reserved_bytes;
    for slot in state.live.values_mut() {
        slot.matched = 0;
    }
    let mut owners: HashMap<&str, u64> = HashMap::with_capacity(state.owners.len() + 4);
    let mut added: Vec<(u64, u64, &str)> = Vec::new();
    for a in &report.allocations {
        *owners.entry(split(&a.name).0).or_default() += a.size;
        let mut hasher = DefaultHasher::new();
        a.name.hash(&mut hasher);
        let key = Key {
            offset: a.offset,
            size: a.size,
            name: hasher.finish(),
        };
        let slot = state.live.entry(key).or_insert_with(|| Slot {
            name: a.name.as_str().into(),
            ids: Vec::new(),
            matched: 0,
        });
        if slot.matched < slot.ids.len() {
            slot.matched += 1;
        } else {
            *next_id += 1;
            slot.ids.push(*next_id);
            slot.matched += 1;
            added.push((*next_id, a.size, a.name.as_str()));
        }
    }
    let mut changed = !added.is_empty();
    // Frees first, so a viewer replaying them never counts both.
    state.live.retain(|key, slot| {
        for id in slot.ids.drain(slot.matched..) {
            changed = true;
            let (owner, label) = split(&slot.name);
            emit(AllocKind::Free, id, key.size, owner, label);
        }
        !slot.ids.is_empty()
    });
    for (id, size, name) in added {
        let (owner, label) = split(name);
        emit(new_kind.clone(), id, size, owner, label);
    }
    state.owners = owners
        .into_iter()
        .map(|(owner, bytes)| (owner.to_owned(), bytes))
        .collect();
    changed
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::wgt::{AllocationReport, AllocatorReport};

    fn report(allocations: &[(&str, u64, u64)]) -> AllocatorReport {
        AllocatorReport {
            allocations: allocations
                .iter()
                .map(|&(name, offset, size)| AllocationReport {
                    name: name.into(),
                    offset,
                    size,
                })
                .collect(),
            blocks: Vec::new(),
            total_allocated_bytes: allocations.iter().map(|a| a.2).sum(),
            total_reserved_bytes: 1 << 20,
        }
    }

    #[test]
    fn a_new_report_yields_the_allocations_and_frees_between_them() {
        let owned = format!(
            "Helio/shadow{}atlas",
            wgpu::wgt::allocation_owner::SEPARATOR
        );
        let mut state = DeviceState::default();
        let mut next = 0;
        let mut run = |state: &mut DeviceState, r: &AllocatorReport, kind: AllocKind| {
            let mut events = Vec::new();
            let changed = apply(state, r, &mut next, kind, |k, id, size, owner, label| {
                events.push((k, id, size, owner.to_owned(), label.to_owned()));
            });
            (changed, events)
        };
        let (changed, first) = run(
            &mut state,
            &report(&[(&owned, 0, 100), ("staging", 100, 20), ("staging", 100, 20)]),
            AllocKind::Baseline,
        );
        assert!(changed);
        assert_eq!(first.len(), 3);
        assert!(first.iter().all(|e| e.0 == AllocKind::Baseline));
        assert_eq!(
            (first[0].3.as_str(), first[0].4.as_str()),
            ("Helio/shadow", "atlas")
        );
        assert_eq!(state.owners["Unscoped"], 40);

        // One of two equal allocations goes, one new one comes.
        let (changed, second) = run(
            &mut state,
            &report(&[(&owned, 0, 100), ("staging", 100, 20), ("mips", 200, 8)]),
            AllocKind::Alloc,
        );
        assert!(changed);
        assert_eq!(second.len(), 2);
        assert_eq!(
            (second[0].0.clone(), second[0].4.as_str()),
            (AllocKind::Free, "staging")
        );
        assert_eq!(
            (second[1].0.clone(), second[1].1, second[1].4.as_str()),
            (AllocKind::Alloc, 4, "mips")
        );
        // Ids of what stayed are kept; nothing changed means nothing said.
        let (changed, third) = run(
            &mut state,
            &report(&[(&owned, 0, 100), ("staging", 100, 20), ("mips", 200, 8)]),
            AllocKind::Alloc,
        );
        assert!(!changed && third.is_empty());
    }

    /// What the frame thread pays (counters) and what the sampler pays
    /// (report and comparison) with many allocations (run by hand:
    /// `--ignored --nocapture`).
    #[test]
    #[ignore = "needs a GPU; prints timings"]
    fn the_cost_of_a_sample_with_many_allocations() {
        let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, _queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let mut buffers = Vec::new();
        for count in [1_000usize, 5_000, 20_000] {
            while buffers.len() < count {
                buffers.push(device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("bench buffer"),
                    size: 4096,
                    usage: wgpu::BufferUsages::UNIFORM,
                    mapped_at_creation: false,
                }));
            }
            let mut state = DeviceState::default();
            let mut next = 0;
            let report = device.generate_allocator_report().expect("a report");
            apply(
                &mut state,
                &report,
                &mut next,
                AllocKind::Baseline,
                |_, _, _, _, _| {},
            );
            let mut counter_time = Duration::ZERO;
            let mut report_time = Duration::ZERO;
            let mut diff_time = Duration::ZERO;
            let runs = 50;
            for _ in 0..runs {
                let t = Instant::now();
                std::hint::black_box(counters_of(&device));
                counter_time += t.elapsed();
                let t = Instant::now();
                let report = device.generate_allocator_report().expect("a report");
                report_time += t.elapsed();
                let t = Instant::now();
                apply(
                    &mut state,
                    &report,
                    &mut next,
                    AllocKind::Alloc,
                    |_, _, _, _, _| {},
                );
                diff_time += t.elapsed();
            }
            println!(
                "{count} allocations: frame thread (counters) {:.1} us; sampler thread: report {:.2} ms, compare {:.2} ms",
                counter_time.as_secs_f64() * 1.0e6 / f64::from(runs),
                report_time.as_secs_f64() * 1.0e3 / f64::from(runs),
                diff_time.as_secs_f64() * 1.0e3 / f64::from(runs),
            );
        }
    }
}
