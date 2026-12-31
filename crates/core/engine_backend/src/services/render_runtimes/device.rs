//! The engine's GPU device: the headless fallback and the one factory every
//! host uses so the device carries what Helio needs.
pub(super) fn headless_device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let mut descriptor = helio_core::wgpu_instance_descriptor();
    // Never a graphics API that is dangerous on this computer.
    descriptor.backends &= engine_state::settings::any_backends();
    let instance = wgpu::Instance::new(descriptor);
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    request_engine_device(
        &adapter,
        &wgpu::DeviceDescriptor {
            label: Some("Pulsar engine device"),
            ..Default::default()
        },
        // A headless device draws content with no window of its own (a
        // tool's thumbnails), so it follows the project: its
        // ray tracing tier and acceleration structures, and the schema defaults
        // in a process that loaded no project settings. The editor's window
        // device is the editor's (`DevicePolicy::editor`); this fallback is
        // only reached before a window offered one, or with no window at all.
        &engine_state::settings::DevicePolicy::project(),
    )
    .map_err(|error| tracing::warn!("No GPU device for the engine: {error}"))
    .ok()
}

/// Where a process given `named` as its `PULSAR_PIPELINE_CACHE` may keep what
/// its driver compiled: one file for each graphics API this system has.
pub fn pipeline_cache_files(named: &std::path::Path) -> Vec<std::path::PathBuf> {
    let native: &[wgpu::Backend] = if cfg!(target_vendor = "apple") {
        &[wgpu::Backend::Metal]
    } else if cfg!(windows) {
        &[wgpu::Backend::Dx12, wgpu::Backend::Vulkan]
    } else {
        &[wgpu::Backend::Vulkan]
    };
    native
        .iter()
        .map(|&backend| helio::driver_cache_file(named, backend))
        .collect()
}

/// Requests the device the engine renders with from `adapter`: what `host`
/// asks for (a window's own needs, or nothing for a headless process), raised
/// to what Helio needs, and `policy`'s choices of ray tracing tier and
/// acceleration-structure build. Every device the engine draws on comes from
/// here: a windowed host (the editor's window, which
/// [`RenderRuntimes::offer_device`] shares with the engine) passes this as its
/// device factory, so the shared device carries Helio's features and the
/// adapter's full binding-array limits, which size the material texture table
/// (`helio_core::texture_table_capacity`).
///
/// The policy is the caller's: `DevicePolicy::editor()` for the editor's own
/// window, whose device is created before any project is open,
/// `DevicePolicy::project()` for a game, whose project settings are loaded
/// first. This function reads no setting itself, so a host can never get
/// another host's device. What `host` asked for in ray queries is not read:
/// the tier is the policy's.
pub fn request_engine_device(
    adapter: &wgpu::Adapter,
    host: &wgpu::DeviceDescriptor<'_>,
    policy: &engine_state::settings::DevicePolicy,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    crate::services::device_extensions::request_device(
        adapter,
        &engine_device_descriptor(adapter, host, policy),
    )
}

/// The engine's device on `adapter`: what the `host` window asks for, with
/// Helio's features and limits on top, and `policy`'s ray tracing tier and
/// memory blocks. For a host that makes the device some other way than
/// [`request_engine_device`] (through OpenXR).
pub fn engine_device_descriptor<'a>(
    adapter: &wgpu::Adapter,
    host: &wgpu::DeviceDescriptor<'a>,
    policy: &engine_state::settings::DevicePolicy,
) -> wgpu::DeviceDescriptor<'a> {
    use engine_state::settings::StaticBlasBuild;
    // SceneDB names itself the owner of what it allocates on any engine device
    // (`services::vram`; wgpu's allocation owners).
    pulsar_scenedb::gpu::set_owner_hook(|| {
        Box::new(wgpu::wgt::allocation_owner::root_scope("SceneDB"))
    });
    // A pool that grew is let go of by every bind group kept over it.
    pulsar_scenedb::gpu::on_buffer_replaced(super::replaced_pools::replaced);
    let ray_query = wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    let adapter_features = helio::usable_adapter_features(adapter);
    let info = adapter.get_info();
    // For crash reports: said before the device is asked for, so that a driver
    // that fails there is named too.
    engine_fs::crash_reports::set_gpu(engine_fs::crash_reports::Gpu::new(
        &info.name,
        backend_name(info.backend),
        &info.driver,
        &info.driver_info,
    ));
    tracing::info!(
        "Engine device: {} through {:?} (driver {} {}), pipeline cache {}, static BLAS {}",
        info.name,
        info.backend,
        info.driver,
        info.driver_info,
        if adapter_features.contains(wgpu::Features::PIPELINE_CACHE) {
            "available"
        } else {
            "not available on this backend"
        },
        policy.static_blas_build.as_str()
    );
    // A device-level choice the plugins' BLAS managers read when they are made.
    helio_core::set_default_static_build(match policy.static_blas_build {
        StaticBlasBuild::Auto => None,
        StaticBlasBuild::FastTrace => Some(helio_core::StaticBuild::FastTrace),
        StaticBlasBuild::FastBuild => Some(helio_core::StaticBuild::FastBuild),
    });
    let wanted = policy.hardware_ray_queries;
    let helio_features = if wanted {
        helio::required_wgpu_features(adapter_features)
    } else {
        helio::required_wgpu_features(adapter_features - ray_query)
    };
    // Cooked textures are BC7 where the device samples it
    // (`helio_component::cooked_texture::CookFormat::best_for`); without the
    // feature every texture is cooked and held as RGBA8, four times the video
    // memory and the bandwidth. Every engine device asks for it, whatever host
    // made it.
    let texture_compression = adapter_features & wgpu::Features::TEXTURE_COMPRESSION_BC;
    let features = (host.required_features - ray_query) | helio_features | texture_compression;
    // Each limit the better of the host's and Helio's (the texture table holds
    // as many textures as the binding arrays allow), except the buffer size:
    // wgpu-core asserts `max_buffer_size <= u32::MAX` at device creation, so
    // it is Helio's clamp of the adapter's (`helio::required_wgpu_limits`).
    let helio_limits = helio::required_wgpu_limits(adapter.limits());
    let required_limits = wgpu::Limits {
        max_buffer_size: helio_limits.max_buffer_size,
        ..host
            .required_limits
            .clone()
            .or_better_values_from(&helio_limits)
    };
    // The acknowledgement wgpu wants beside an experimental feature: Helio's
    // for ray queries, else whatever the host passed for its own.
    let ray_queries = features.contains(ray_query);
    let experimental_features = if ray_queries {
        helio::required_experimental_features(features)
    } else {
        host.experimental_features
    };
    if ray_queries {
        tracing::info!("Engine device: hardware ray queries on");
    } else if adapter_features.contains(ray_query) {
        tracing::info!(
            "Engine device: hardware ray queries turned off; rendering on the tier without ray \
             tracing (Renderer Device settings: Editor Settings for the editor, Project Settings \
             for a build; then restart)"
        );
    } else {
        tracing::info!(
            "Engine device: this adapter runs no hardware ray queries; rendering on the tier \
             without ray tracing"
        );
    }
    wgpu::DeviceDescriptor {
        label: host.label,
        required_features: features,
        required_limits,
        experimental_features,
        memory_hints: memory_hints(&host.memory_hints, policy),
        trace: host.trace.clone(),
        default_queue: wgpu::QueueDescriptor::default(),
    }
}

/// The policy's memory blocks for a host that asked for nothing in particular
/// (wgpu's default); what a phone or a standalone headset asks for stays.
fn memory_hints(
    host: &wgpu::MemoryHints,
    policy: &engine_state::settings::DevicePolicy,
) -> wgpu::MemoryHints {
    match host {
        wgpu::MemoryHints::Performance => policy.memory_blocks.hints(),
        asked => asked.clone(),
    }
}

/// What a person can do when no graphics card here can draw, for the message
/// that a host shows instead of its window.
pub fn no_gpu_advice() -> &'static str {
    if cfg!(target_os = "macos") {
        "It needs a graphics card with Metal.\n\nInstall the newest version of macOS and try again. \
         If that does not help, this computer's graphics card may be too old."
    } else {
        "It needs a graphics card with Vulkan or, on Windows, Direct3D 12.\n\nInstall the newest \
         graphics driver from the maker of the card (NVIDIA, AMD or Intel), restart the computer \
         and try again. If that does not help, the graphics card may be too old."
    }
}

/// The graphics API as a report names it.
fn backend_name(backend: wgpu::Backend) -> &'static str {
    match backend {
        wgpu::Backend::Vulkan => "Vulkan",
        wgpu::Backend::Dx12 => "Direct3D 12",
        wgpu::Backend::Metal => "Metal",
        wgpu::Backend::Gl => "OpenGL",
        wgpu::Backend::BrowserWebGpu => "WebGPU",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_state::settings::{DevicePolicy, MemoryBlocks};

    #[test]
    fn a_desktop_device_takes_the_chosen_blocks_and_a_phone_keeps_its_own() {
        let blocks = |host: wgpu::MemoryHints, memory_blocks| {
            let policy = DevicePolicy {
                memory_blocks,
                ..DevicePolicy::project()
            };
            match memory_hints(&host, &policy) {
                wgpu::MemoryHints::Manual {
                    suballocated_device_memory_block_size: size,
                } => Some((size.start >> 20, size.end >> 20)),
                _ => None,
            }
        };
        let desktop = wgpu::MemoryHints::default;
        assert_eq!(blocks(desktop(), MemoryBlocks::Small), Some((16, 64)));
        assert_eq!(blocks(desktop(), MemoryBlocks::Large), Some((128, 256)));
        let phone = wgpu::MemoryHints::MemoryUsage;
        assert_eq!(blocks(phone, MemoryBlocks::Large), None);
    }
}
