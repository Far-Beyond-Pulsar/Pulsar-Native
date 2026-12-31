//! Making the engine's GPU through OpenXR, once, at startup.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use engine_backend::services::device_loss::DeviceLoss;
use engine_backend::services::gpu_clock;
use engine_backend::services::render_runtimes::engine_device_descriptor;
use helio_xr::XrInstance;
use parking_lot::Mutex;

/// What a window system asks to make its GPU with: given the features it
/// needs, the whole GPU, or `None` to make it as usual.
pub type GpuFactory = Arc<
    dyn Fn(
            wgpu::Features,
        )
            -> Option<anyhow::Result<(wgpu::Instance, wgpu::Adapter, wgpu::Device, wgpu::Queue)>>
        + Send
        + Sync,
>;

/// A GPU made through OpenXR, with the runtime it was made through.
pub(crate) struct Booted {
    /// This GPU's connection to the runtime. A process may have one at a
    /// time, so it is closed before a replacement's is opened.
    pub xr: XrInstance,
    pub instance: wgpu::Instance,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The headset's name, as its runtime reports it.
    pub headset: String,
    /// The window system's own watcher on the device, once it has one; kept
    /// here, as a lost device is no longer listed.
    loss: OnceLock<DeviceLoss>,
}

impl Booted {
    /// Whether this device has been lost.
    pub fn lost(&self) -> bool {
        if self.loss.get().is_none() {
            if let Some(loss) = DeviceLoss::existing(&self.device) {
                let _ = self.loss.set(loss);
            }
        }
        self.loss.get().is_some_and(DeviceLoss::is_lost)
    }
}

/// The latest GPU made through OpenXR.
static BOOTED: Mutex<Option<Arc<Booted>>> = Mutex::new(None);
static FAILURE: Mutex<Option<String>> = Mutex::new(None);
/// When lost GPUs were replaced through OpenXR.
static REPLACED: Mutex<Vec<Instant>> = Mutex::new(Vec::new());

/// A GPU lost this often is not made through OpenXR again: the editor gets an
/// ordinary one, so it is not held to a way that keeps failing.
const MOST_REPLACEMENTS: usize = 3;
const REPLACEMENT_WINDOW: Duration = Duration::from_secs(600);

/// Whether another replacement is allowed at `now`; counts it if so.
fn allow_replacement(replaced: &mut Vec<Instant>, now: Instant) -> bool {
    replaced.retain(|at| now.saturating_duration_since(*at) < REPLACEMENT_WINDOW);
    let allowed = replaced.len() < MOST_REPLACEMENTS;
    if allowed {
        replaced.push(now);
    }
    allowed
}

/// The process started with a graphics API OpenXR is not used with.
static WITHOUT_VULKAN: AtomicBool = AtomicBool::new(false);

pub(crate) fn started_without_vulkan() -> bool {
    WITHOUT_VULKAN.load(Ordering::Relaxed)
}

/// Whether the graphics backend chosen now (for the next start, if it was
/// changed since this one) lets the engine use Vulkan.
pub(crate) fn vulkan_chosen() -> bool {
    use engine_state::{known_issues::advice, settings::BackendPreference};
    // Automatic avoids Vulkan where it is dangerous.
    let automatic = advice().is_none_or(|advice| advice.avoid != BackendPreference::Vulkan);
    engine_state::settings::global_config()
        .get(
            engine_state::settings::NS_EDITOR,
            "renderer",
            "backend_preference",
        )
        .ok()
        .and_then(|value| {
            let preference = value.as_str().ok()?;
            Some(allows_vulkan(preference, automatic))
        })
        .unwrap_or(automatic)
}

/// Whether `backend_preference` allows Vulkan, where Automatic does or not.
fn allows_vulkan(backend_preference: &str, automatic: bool) -> bool {
    match backend_preference {
        "vulkan" => true,
        "dx12" | "metal" | "gl" => false,
        _ => automatic,
    }
}

pub(crate) fn booted() -> Option<Arc<Booted>> {
    BOOTED.lock().clone()
}

/// Why the GPU was not made through OpenXR, if that was tried.
pub(crate) fn failure() -> Option<String> {
    FAILURE.lock().clone()
}

/// Set to anything to start without touching OpenXR.
const OPT_OUT: &str = "PULSAR_NO_VR";

/// The factory a host gives its window system, or `None` when the host
/// starts without Vulkan (`vulkan` false), which a headset needs here. It
/// makes nothing unless a VR runtime is already running, so starting the
/// engine never starts one.
pub fn gpu_factory(vulkan: bool) -> Option<GpuFactory> {
    WITHOUT_VULKAN.store(!vulkan, Ordering::Relaxed);
    vulkan.then(factory)
}

fn factory() -> GpuFactory {
    Arc::new(|features| {
        if std::env::var_os(OPT_OUT).is_some() || !crate::watch::runtime_running_now() {
            return None;
        }
        let replacing = match booted() {
            // A lost GPU is replaced through OpenXR too, so VR can go on.
            Some(current) if current.lost() => {
                if !allow_replacement(&mut REPLACED.lock(), Instant::now()) {
                    tracing::error!(
                        "The GPU made through OpenXR was lost too often; making an ordinary one"
                    );
                    return None;
                }
                // Its session ends on seeing the loss.
                crate::session::wait_until_over(Duration::from_secs(3));
                drop(current);
                close_lost();
                true
            }
            // The window system makes one GPU: another request while it is
            // alive takes the usual path.
            Some(_) => return None,
            // Startup already failed: it is not tried again.
            None if failure().is_some() => return None,
            None => false,
        };
        let made = if replacing {
            retry(&REPLACEMENT_WAITS, || make(features))
        } else {
            make(features)
        };
        Some(match made {
            Ok((booted, adapter)) => {
                tracing::info!(
                    headset = %booted.headset,
                    replacement = replacing,
                    "GPU made through OpenXR"
                );
                let gpu = (
                    booted.instance.clone(),
                    adapter,
                    booted.device.clone(),
                    booted.queue.clone(),
                );
                *BOOTED.lock() = Some(Arc::new(booted));
                *FAILURE.lock() = None;
                Ok(gpu)
            }
            Err(error) => {
                tracing::warn!("VR is not available: {error:#}");
                *FAILURE.lock() = Some(format!("{error:#}"));
                Err(error)
            }
        })
    })
}

/// Forget the lost GPU and close its connection to the runtime. After a GPU
/// crash the runtime refuses to work through the old one.
fn close_lost() {
    let Some(lost) = BOOTED.lock().take() else {
        return;
    };
    // Its calibration would keep the device alive.
    gpu_clock::forget(&lost.device);
    if Arc::strong_count(&lost) > 1 {
        tracing::warn!("The lost GPU is still in use, so its OpenXR connection stays open for now");
    }
}

/// How long to wait before each try at a replacement. Right after a crash the
/// driver and the runtime are still recovering. The window waits meanwhile:
/// it has no GPU to draw with anyway.
const REPLACEMENT_WAITS: [Duration; 4] = [
    Duration::from_millis(250),
    Duration::from_millis(750),
    Duration::from_secs(2),
    Duration::from_secs(3),
];

/// `attempt` after each of `waits` until one succeeds; else the last error.
fn retry<T>(
    waits: &[Duration],
    mut attempt: impl FnMut() -> anyhow::Result<T>,
) -> anyhow::Result<T> {
    let mut last = anyhow::anyhow!("not tried");
    for (tried, wait) in waits.iter().enumerate() {
        std::thread::sleep(*wait);
        match attempt() {
            Ok(made) => return Ok(made),
            Err(error) => {
                tracing::warn!("Replacing the GPU, try {}: {error:#}", tried + 1);
                last = error;
            }
        }
    }
    Err(last)
}

/// A GPU made through a new connection to the runtime, and the adapter it is
/// on, which only the window system keeps.
fn make(features: wgpu::Features) -> anyhow::Result<(Booted, wgpu::Adapter)> {
    let xr = XrInstance::create("Pulsar Editor").context("connecting to the OpenXR runtime")?;
    let instance = helio_xr::create_wgpu_instance(&xr.instance, xr.system)
        .context("creating Vulkan through OpenXR")?;
    let describe = |adapter: &wgpu::Adapter| {
        let host = wgpu::DeviceDescriptor {
            label: Some("Pulsar engine device (OpenXR)"),
            required_features: features,
            required_limits: wgpu::Limits {
                max_binding_array_elements_per_shader_stage: 512,
                ..adapter.limits()
            },
            ..Default::default()
        };
        // The device the editor draws with: this machine's device settings
        // (a build's device comes from its project, which a game reads before
        // it makes one).
        engine_device_descriptor(
            adapter,
            &host,
            &engine_state::settings::DevicePolicy::editor(),
        )
    };
    let (adapter, device, queue) = helio_xr::create_wgpu_device_for(
        &xr.instance,
        xr.system,
        &instance,
        &describe,
        gpu_clock::vulkan_extensions(),
    )
    .context("creating the GPU device through OpenXR")?;
    if !gpu_clock::adopt(&device) {
        tracing::info!(
            "This GPU's timestamps cannot be calibrated: the profiler shows GPU durations only"
        );
    }
    let headset = xr
        .instance
        .system_properties(xr.system)
        .map(|properties| properties.system_name)
        .unwrap_or_else(|_| "headset".to_owned());
    Ok((
        Booted {
            xr,
            instance,
            device,
            queue,
            headset,
            loss: OnceLock::new(),
        },
        adapter,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_replacement_is_tried_until_it_works_or_the_waits_run_out() {
        let waits = [Duration::ZERO; 3];
        let mut tries = 0;
        let third = retry(&waits, || {
            tries += 1;
            anyhow::ensure!(tries == 3, "not yet");
            Ok(tries)
        });
        assert_eq!(third.expect("the third try"), 3);
        let mut tries = 0;
        let never: anyhow::Result<()> = retry(&waits, || {
            tries += 1;
            anyhow::bail!("try {tries}")
        });
        assert_eq!(tries, 3);
        assert_eq!(never.expect_err("all fail").to_string(), "try 3");
    }

    #[test]
    fn a_gpu_that_keeps_being_lost_stops_being_replaced() {
        let start = Instant::now();
        let mut replaced = Vec::new();
        for second in 0..MOST_REPLACEMENTS as u64 {
            assert!(allow_replacement(
                &mut replaced,
                start + Duration::from_secs(second)
            ));
        }
        assert!(!allow_replacement(
            &mut replaced,
            start + Duration::from_secs(60)
        ));
        // Long after, it may be tried again.
        assert!(allow_replacement(
            &mut replaced,
            start + REPLACEMENT_WINDOW * 2
        ));
    }

    #[test]
    fn only_choosing_another_api_rules_vulkan_out() {
        for allows in ["auto", "vulkan", "anything new"] {
            assert!(super::allows_vulkan(allows, true));
        }
        for refuses in ["dx12", "metal", "gl"] {
            assert!(!super::allows_vulkan(refuses, true));
        }
        // Where Vulkan is dangerous, only asking for it by name allows it.
        assert!(!super::allows_vulkan("auto", false));
        assert!(super::allows_vulkan("vulkan", false));
    }
}
