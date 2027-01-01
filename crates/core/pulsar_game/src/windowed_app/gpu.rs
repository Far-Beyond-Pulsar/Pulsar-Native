//! The game's GPU device, which its windows share.

use engine_backend::services::device_loss::DeviceLoss;
use std::sync::Arc;

pub(super) struct GpuContext {
    pub(super) instance: wgpu::Instance,
    /// `None` until the first window opens, and from a loss until there is a new
    /// one ([`super::recovery`]).
    current: Option<GpuDevice>,
    /// What this game's device is created with: its project's
    /// (`project.renderer_device`), which `prepare_engine` loaded before the
    /// app exists. A game has no editor settings file to read.
    pub(super) policy: engine_state::settings::DevicePolicy,
}

struct GpuDevice {
    adapter: wgpu::Adapter,
    device: Arc<wgpu::Device>,
    queue: Arc<wgpu::Queue>,
    loss: DeviceLoss,
}

/// Why there is no GPU device.
#[derive(Debug, thiserror::Error)]
pub(super) enum GpuError {
    #[error("no graphics driver can show the game's window: {0}")]
    Surface(#[from] wgpu::CreateSurfaceError),
    #[error("no graphics card was found that can show the game's window: {0}")]
    Adapter(#[from] wgpu::RequestAdapterError),
    #[error("{card} could not be used: {error}")]
    Device {
        /// The card's name, its graphics API and its driver.
        card: String,
        error: wgpu::RequestDeviceError,
    },
}

/// Whether the player wants the graphics API that `advice` warns of anyway,
/// which the project's settings ask for.
fn insists(advice: &engine_state::known_issues::Advice) -> bool {
    let (avoid, instead) = (advice.avoid.label(), advice.instead.label());
    let question = format!(
        "{}\n\n{}\n\nThis game is set to use {avoid}. Use {instead} instead? Choose Yes unless \
         you accept this risk.",
        advice.issue.title, advice.issue.description
    );
    crate::crash_report::ask_player(&question) == Some(false)
}

impl GpuContext {
    pub(super) fn new(display: winit::event_loop::OwnedDisplayHandle) -> Self {
        let policy = engine_state::settings::DevicePolicy::project();
        tracing::info!(
            backend = policy.backend.as_str(),
            gpu = policy.gpu.as_str(),
            ray_queries = policy.hardware_ray_queries,
            static_blas = policy.static_blas_build.as_str(),
            frame_latency = policy.max_frame_latency,
            "Game device policy (Project Settings > Renderer Device)"
        );
        Self {
            instance: wgpu::Instance::new(
                wgpu::InstanceDescriptor {
                    backends: policy.choose_backends(insists).backends,
                    flags: wgpu::InstanceFlags::empty(),
                    ..wgpu::InstanceDescriptor::new_without_display_handle()
                }
                .with_display_handle(Box::new(display)),
            ),
            current: None,
            policy,
        }
    }

    /// Make the device, one that can show on `surface`, if there is none.
    pub(super) fn ensure_device(&mut self, surface: &wgpu::Surface<'_>) -> Result<(), GpuError> {
        if self.current.is_some() {
            return Ok(());
        }

        let adapter =
            pollster::block_on(self.instance.request_adapter(&wgpu::RequestAdapterOptions {
                power_preference: self.policy.power_preference(),
                compatible_surface: Some(surface),
                force_fallback_adapter: false,
                apply_limit_buckets: false,
            }))?;

        // The engine's device, as the editor's window gets it: Helio's
        // features and limits, and the project's ray tracing tier.
        let (device, queue) = engine_backend::services::render_runtimes::request_engine_device(
            &adapter,
            &wgpu::DeviceDescriptor {
                label: Some("Pulsar GPU Device"),
                // A phone's GPU shares the system's memory: allocate in small
                // blocks there, so what is reserved follows what is used.
                memory_hints: if cfg!(target_os = "android") {
                    wgpu::MemoryHints::MemoryUsage
                } else {
                    wgpu::MemoryHints::default()
                },
                ..Default::default()
            },
            &self.policy,
        )
        .map_err(|error| {
            let info = adapter.get_info();
            GpuError::Device {
                card: format!(
                    "{} ({:?}, driver {} {})",
                    info.name, info.backend, info.driver, info.driver_info
                ),
                error,
            }
        })?;

        let info = adapter.get_info();
        tracing::info!(
            backend = ?info.backend,
            device = %info.name,
            driver = %info.driver,
            "GPU initialised"
        );

        crate::capabilities::drawing_with(&device);
        self.current = Some(GpuDevice {
            adapter,
            loss: DeviceLoss::watch(&device),
            device: Arc::new(device),
            queue: Arc::new(queue),
        });
        Ok(())
    }

    fn current(&self) -> &GpuDevice {
        self.current.as_ref().expect("GPU not initialised")
    }
    pub(super) fn adapter(&self) -> &wgpu::Adapter {
        &self.current().adapter
    }
    pub(super) fn device(&self) -> Arc<wgpu::Device> {
        self.current().device.clone()
    }
    pub(super) fn queue(&self) -> Arc<wgpu::Queue> {
        self.current().queue.clone()
    }

    pub(super) fn has_device(&self) -> bool {
        self.current.is_some()
    }

    /// The watcher of the device in use.
    pub(super) fn loss(&self) -> Option<&DeviceLoss> {
        self.current.as_ref().map(|gpu| &gpu.loss)
    }

    /// Whether the device in use was lost.
    pub(super) fn is_lost(&self) -> bool {
        self.loss().is_some_and(DeviceLoss::is_lost)
    }

    /// Let go of a lost device; the next [`Self::ensure_device`] makes another.
    pub(super) fn leave_device(&mut self) {
        if let Some(gpu) = self.current.take() {
            engine_backend::services::gpu_clock::forget(&gpu.device);
            super::gpu_work::let_go(|| drop((gpu.queue, gpu.device)));
        }
    }
}
