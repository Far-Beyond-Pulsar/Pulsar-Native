//! The headset's side of the game's GPU: a Vulkan instance and device made the
//! way OpenXR requires, the session, its two-layer images and the controllers.

use anyhow::{bail, Context as _};
use engine_backend::services::device_loss::DeviceLoss;
use engine_backend::services::gpu_clock;
use engine_backend::services::render_runtimes::{self, engine_device_descriptor};
use helio_xr::{XrInput, XrInstance, XrSession, XrSwapchain};

/// The longest application name OpenXR takes, in bytes.
const APP_NAME_BYTES: usize = 127;

/// Everything the headset draws with. Fields drop in order: what was made from
/// the device goes before it, and the runtime connection goes last.
pub(super) struct HeadsetGpu {
    pub swapchain: XrSwapchain,
    pub session: XrSession,
    pub input: XrInput,
    pub loss: DeviceLoss,
    pub queue: wgpu::Queue,
    pub device: wgpu::Device,
    _instance: wgpu::Instance,
    _xr: XrInstance,
}

/// `name` cut to what OpenXR takes, on a character boundary.
fn app_name(name: &str) -> &str {
    let mut end = name.len().min(APP_NAME_BYTES);
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    &name[..end]
}

impl HeadsetGpu {
    /// Connect to the headset's runtime and make the game's GPU through it,
    /// as the project's device settings ask (`prepare_engine` has loaded
    /// them).
    pub fn new(application_name: &str) -> anyhow::Result<Self> {
        let xr = XrInstance::create(app_name(application_name))
            .context("connecting to the headset's OpenXR runtime")?;
        let instance = helio_xr::create_wgpu_instance(&xr.instance, xr.system)
            .context("creating Vulkan through OpenXR")?;
        let policy = engine_state::settings::DevicePolicy::project();
        let describe = |adapter: &wgpu::Adapter| {
            engine_device_descriptor(
                adapter,
                &wgpu::DeviceDescriptor {
                    label: Some("Pulsar GPU Device (OpenXR)"),
                    // A standalone headset's GPU shares the system's memory.
                    memory_hints: if cfg!(target_os = "android") {
                        wgpu::MemoryHints::MemoryUsage
                    } else {
                        wgpu::MemoryHints::default()
                    },
                    ..Default::default()
                },
                &policy,
            )
        };
        let (_adapter, device, queue) = helio_xr::create_wgpu_device_for(
            &xr.instance,
            xr.system,
            &instance,
            &describe,
            gpu_clock::vulkan_extensions(),
        )
        .context("creating the GPU device through OpenXR")?;
        gpu_clock::adopt(&device);
        crate::capabilities::drawing_with(&device);
        render_runtimes::global().offer_device(device.clone(), queue.clone());
        let loss = DeviceLoss::watch(&device);

        // The actions are declared before the session and attached once.
        let input = XrInput::new(&xr.instance).context("declaring controller input")?;
        let session = XrSession::create(&xr.instance, xr.system, &instance, &device, &queue)
            .context("creating the OpenXR session")?;
        input
            .attach(&session.session)
            .context("attaching controller input")?;
        let swapchain = XrSwapchain::create(
            &device,
            &session.session,
            session.width,
            session.height,
            wgpu::TextureFormat::Rgba8UnormSrgb,
        )
        .context("creating the headset's images")?;
        if swapchain.array_size < 2 {
            bail!("the runtime offers no two-layer images, which each eye needs");
        }
        tracing::info!(
            width = swapchain.width,
            height = swapchain.height,
            format = ?swapchain.format,
            "Headset session created"
        );
        Ok(Self {
            swapchain,
            session,
            input,
            loss,
            queue,
            device,
            _instance: instance,
            _xr: xr,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::app_name;

    #[test]
    fn a_long_title_is_cut_on_a_character() {
        assert_eq!(app_name("Game"), "Game");
        let long = "é".repeat(100);
        assert_eq!(app_name(&long), "é".repeat(63));
    }
}
