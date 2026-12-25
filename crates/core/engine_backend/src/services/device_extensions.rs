//! The Vulkan extensions the engine's device is opened with beyond wgpu's own,
//! where the adapter has them.
//!
//! wgpu enables what its features need and nothing else, and a device's
//! extensions are fixed when it is opened: before any project, so before the
//! plugins that could use them. An extension nobody ends up using costs
//! nothing, and an adapter without one gets the device it always did.

/// What NVIDIA's DLSS runs on. All or none are enabled: a plugin asks with
/// [`has_all`].
#[cfg(any(windows, target_os = "linux"))]
pub const DLSS: &[&std::ffi::CStr] = &[
    c"VK_NVX_binary_import",
    c"VK_NVX_image_view_handle",
    ash::khr::push_descriptor::NAME,
    ash::khr::buffer_device_address::NAME,
];

/// Whether `device` was opened with every one of `extensions`.
#[cfg(any(windows, target_os = "linux"))]
pub fn has_all(device: &wgpu::Device, extensions: &[&std::ffi::CStr]) -> bool {
    // SAFETY: the guard is only read from.
    unsafe { device.as_hal::<wgpu::hal::api::Vulkan>() }.is_some_and(|hal| {
        extensions
            .iter()
            .all(|wanted| hal.enabled_device_extensions().contains(wanted))
    })
}

/// Opens the engine's device, with the extensions this module and
/// [`super::gpu_clock`] want where the adapter has them.
pub fn request_device(
    adapter: &wgpu::Adapter,
    desc: &wgpu::DeviceDescriptor<'_>,
) -> Result<(wgpu::Device, wgpu::Queue), wgpu::RequestDeviceError> {
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(opened) = vulkan::request_device(adapter, desc) {
        if super::gpu_clock::adopt(&opened.0) {
            tracing::info!(
                "Engine device: GPU timestamps can be calibrated to the profiler's clock"
            );
        }
        return Ok(opened);
    }
    pollster::block_on(adapter.request_device(desc))
}

#[cfg(any(windows, target_os = "linux"))]
mod vulkan {
    use ash::vk;
    use wgpu::hal::api::Vulkan;

    /// `None` when `adapter` has nothing to add or refuses it, so the caller
    /// opens the device the ordinary way.
    pub(super) fn request_device(
        adapter: &wgpu::Adapter,
        desc: &wgpu::DeviceDescriptor<'_>,
    ) -> Option<(wgpu::Device, wgpu::Queue)> {
        // Chained into the device's creation only where wgpu does not enable
        // the extension itself.
        let addresses = &mut vk::PhysicalDeviceBufferDeviceAddressFeatures::default()
            .buffer_device_address(true);
        // SAFETY: the guard is only read from; the callback adds extensions the
        // adapter has, with the feature its spec asks for, and removes none.
        // The device comes from this adapter with `desc`'s features and limits
        // and goes straight to wgpu.
        let opened = unsafe {
            let hal = adapter.as_hal::<Vulkan>()?;
            let has_all = |wanted: &[&std::ffi::CStr]| {
                wanted
                    .iter()
                    .all(|name| hal.physical_device_capabilities().supports_extension(name))
            };
            let mut extensions = Vec::new();
            for wanted in [super::super::gpu_clock::vulkan_extensions(), super::DLSS] {
                if has_all(wanted) {
                    extensions.extend(wanted);
                }
            }
            if extensions.is_empty() {
                return None;
            }
            let open = hal
                .open_with_callback(
                    desc.required_features,
                    &desc.required_limits,
                    &desc.memory_hints,
                    Some(Box::new(move |args| {
                        extensions.retain(|name| !args.extensions.contains(name));
                        if extensions.contains(&ash::khr::buffer_device_address::NAME) {
                            *args.create_info =
                                std::mem::take(args.create_info).push_next(addresses);
                        }
                        args.extensions.append(&mut extensions);
                    })),
                )
                .map_err(|error| error.to_string());
            open.and_then(|open| {
                adapter
                    .create_device_from_hal::<Vulkan>(open, desc)
                    .map_err(|error| error.to_string())
            })
        };
        opened
            .map_err(|error| {
                tracing::warn!("Engine device: opened without its optional extensions: {error}");
            })
            .ok()
    }
}

#[cfg(all(test, any(windows, target_os = "linux")))]
mod tests {
    use super::*;

    /// The device opens with what this adapter has of the extensions, wgpu's
    /// own included, and works.
    #[test]
    fn the_device_has_the_optional_extensions_its_adapter_has() {
        let mut descriptor = helio_core::wgpu_instance_descriptor();
        descriptor.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(descriptor);
        let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
            eprintln!("skipping: no Vulkan adapter");
            return;
        };
        // SAFETY: only read from.
        let supports = |names: &[&std::ffi::CStr]| unsafe {
            let hal = adapter.as_hal::<wgpu::hal::api::Vulkan>().unwrap();
            names
                .iter()
                .all(|name| hal.physical_device_capabilities().supports_extension(name))
        };
        let addresses = [ash::khr::buffer_device_address::NAME];
        let ray_query = adapter.features() & wgpu::Features::EXPERIMENTAL_RAY_QUERY;
        for features in [wgpu::Features::empty(), ray_query] {
            let (device, queue) = request_device(
                &adapter,
                &wgpu::DeviceDescriptor {
                    required_features: features,
                    required_limits: adapter.limits(),
                    // SAFETY: the test draws nothing with them.
                    experimental_features: unsafe { wgpu::ExperimentalFeatures::enabled() },
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(has_all(&device, DLSS), supports(DLSS));
            let clock = crate::services::gpu_clock::vulkan_extensions();
            assert_eq!(has_all(&device, clock), supports(clock));
            if !features.is_empty() {
                assert!(has_all(&device, &addresses));
            }
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: None,
                size: 16,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            queue.write_buffer(&buffer, 0, &[1; 16]);
            queue.submit([]);
            device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
            crate::services::gpu_clock::forget(&device);
        }
    }
}
