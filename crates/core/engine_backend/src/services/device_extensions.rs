//! The Vulkan extensions and shader features the engine's device is opened with
//! beyond wgpu's own, where the adapter has them.
//!
//! wgpu enables what its features need and nothing else, and what a device has
//! is fixed when it is opened: before any project, so before the plugins that
//! could use it. What nobody ends up using costs nothing, and an adapter
//! without it gets the device it always did.

/// What NVIDIA's DLSS runs on. All or none are enabled: a plugin asks with
/// [`has_all`].
#[cfg(any(windows, target_os = "linux"))]
pub const DLSS: &[&std::ffi::CStr] = &[
    c"VK_NVX_binary_import",
    c"VK_NVX_image_view_handle",
    ash::khr::push_descriptor::NAME,
    ash::khr::buffer_device_address::NAME,
];

/// What compute libraries that bring their own shaders run on (AMD's FSR).
/// They ask the adapter what it supports, not the device what is on, so a
/// device that has these also has on every shader feature they choose by:
/// 8 and 16-bit types in arithmetic, storage and subgroups, 8-bit floats,
/// integer dot products, subgroup sizes, cooperative matrices, the Vulkan
/// memory model, buffer addresses, and storage images without a format.
#[cfg(any(windows, target_os = "linux"))]
pub const SHADERS: &[&std::ffi::CStr] = &[
    ash::khr::_8bit_storage::NAME,
    ash::khr::shader_subgroup_extended_types::NAME,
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
    use std::ffi::{c_void, CStr};
    use std::marker::PhantomData;

    use ash::{ext, khr, vk};
    use wgpu::hal::api::Vulkan;
    use wgpu::hal::vulkan::{Adapter, CreateDeviceCallbackArgs};

    /// `None` when `adapter` has nothing to add or refuses it, so the caller
    /// opens the device the ordinary way.
    pub(super) fn request_device(
        adapter: &wgpu::Adapter,
        desc: &wgpu::DeviceDescriptor<'_>,
    ) -> Option<(wgpu::Device, wgpu::Queue)> {
        // SAFETY: the guard is only read from; the callback adds extensions and
        // features the adapter has, and removes none. The device comes from
        // this adapter with `desc`'s features and limits and goes straight to
        // wgpu.
        let opened = unsafe {
            let hal = adapter.as_hal::<Vulkan>()?;
            let has_all = |wanted: &[&CStr]| {
                wanted
                    .iter()
                    .all(|name| hal.physical_device_capabilities().supports_extension(name))
            };
            let mut extensions = Vec::new();
            for wanted in [
                super::super::gpu_clock::vulkan_extensions(),
                super::DLSS,
                super::SHADERS,
            ] {
                if has_all(wanted) {
                    extensions.extend(wanted);
                }
            }
            if extensions.is_empty() {
                return None;
            }
            // Chained by the callback, so they outlive it.
            let mut own = OwnFeatures::of(&hal);
            let open = hal
                .open_with_callback(
                    desc.required_features,
                    &desc.required_limits,
                    &desc.memory_hints,
                    Some(Box::new(|args: CreateDeviceCallbackArgs<'_, '_, '_>| {
                        let shaders = extensions.contains(&super::SHADERS[0]);
                        extensions.retain(|name| !args.extensions.contains(name));
                        args.extensions.append(&mut extensions);
                        turn_on(&hal, args, shaders.then_some(&mut own));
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

    /// The features of the extensions in `args`, and with `shaders` those of
    /// [`super::SHADERS`].
    fn turn_on<'own>(
        adapter: &Adapter,
        args: CreateDeviceCallbackArgs<'_, 'own, '_>,
        shaders: Option<&'own mut OwnFeatures>,
    ) {
        let has = adapter.get_physical_device_features();
        let supports = |name: &CStr| {
            adapter
                .physical_device_capabilities()
                .supports_extension(name)
        };
        let on = args.device_features;
        // Where the adapter has the extension: it and the features named here.
        macro_rules! turn_on {
            ($extension:expr, $of:ident: $($feature:ident),+) => {
                if let Some(has) = has.$of.as_ref().filter(|_| supports($extension)) {
                    let on = on.$of.get_or_insert_default();
                    $(on.$feature |= has.$feature;)+
                    if !args.extensions.contains(&$extension) {
                        args.extensions.push($extension);
                    }
                }
            };
        }
        if args.extensions.contains(&khr::buffer_device_address::NAME) {
            turn_on!(khr::buffer_device_address::NAME,
                buffer_device_address: buffer_device_address);
        }
        let Some(own) = shaders else {
            return;
        };
        let core = has.get_core();
        on.core.shader_int16 |= core.shader_int16;
        on.core.shader_image_gather_extended |= core.shader_image_gather_extended;
        on.core.shader_storage_image_read_without_format |=
            core.shader_storage_image_read_without_format;
        on.core.shader_storage_image_write_without_format |=
            core.shader_storage_image_write_without_format;
        turn_on!(khr::shader_float16_int8::NAME,
            shader_float16_int8: shader_float16, shader_int8);
        turn_on!(khr::_16bit_storage::NAME,
            _16bit_storage: storage_buffer16_bit_access, uniform_and_storage_buffer16_bit_access);
        turn_on!(ext::subgroup_size_control::NAME,
            subgroup_size_control: subgroup_size_control, compute_full_subgroups);
        turn_on!(khr::shader_integer_dot_product::NAME,
            shader_integer_dot_product: shader_integer_dot_product);
        turn_on!(ext::descriptor_indexing::NAME,
            descriptor_indexing: descriptor_binding_partially_bound,
            shader_storage_buffer_array_non_uniform_indexing);
        turn_on!(khr::vulkan_memory_model::NAME,
            vulkan_memory_model: vulkan_memory_model, vulkan_memory_model_device_scope);
        turn_on!(khr::buffer_device_address::NAME,
            buffer_device_address: buffer_device_address);
        turn_on!(khr::cooperative_matrix::NAME, cooperative_matrix: cooperative_matrix);
        own.chain(args.extensions, args.create_info, supports);
    }

    /// The features of [`super::SHADERS`] that wgpu does not chain itself, as
    /// the adapter has them.
    struct OwnFeatures {
        storage8: vk::PhysicalDevice8BitStorageFeatures<'static>,
        subgroups: vk::PhysicalDeviceShaderSubgroupExtendedTypesFeatures<'static>,
        float8: ShaderFloat8Features<'static>,
    }

    impl OwnFeatures {
        fn of(adapter: &Adapter) -> Self {
            let mut storage8 = vk::PhysicalDevice8BitStorageFeatures::default();
            let mut subgroups = vk::PhysicalDeviceShaderSubgroupExtendedTypesFeatures::default();
            let mut float8 = ShaderFloat8Features::default();
            let mut all = vk::PhysicalDeviceFeatures2::default()
                .push_next(&mut storage8)
                .push_next(&mut subgroups)
                .push_next(&mut float8);
            // SAFETY: the adapter is the instance's, whose version has the
            // call, and a structure it does not know stays as it is.
            unsafe {
                adapter
                    .shared_instance()
                    .raw_instance()
                    .get_physical_device_features2(adapter.raw_physical_device(), &mut all);
            }
            // They are chained again, elsewhere.
            storage8.p_next = std::ptr::null_mut();
            subgroups.p_next = std::ptr::null_mut();
            float8.p_next = std::ptr::null_mut();
            Self {
                storage8,
                subgroups,
                float8,
            }
        }

        fn chain<'own>(
            &'own mut self,
            extensions: &mut Vec<&'static CStr>,
            create: &mut vk::DeviceCreateInfo<'own>,
            supports: impl Fn(&CStr) -> bool,
        ) {
            let mut info = std::mem::take(create)
                .push_next(&mut self.storage8)
                .push_next(&mut self.subgroups);
            if supports(ShaderFloat8Features::EXTENSION) {
                extensions.push(ShaderFloat8Features::EXTENSION);
                info = info.push_next(&mut self.float8);
            }
            *create = info;
        }
    }

    /// `VkPhysicalDeviceShaderFloat8FeaturesEXT`, which `ash` does not have.
    #[repr(C)]
    struct ShaderFloat8Features<'a> {
        s_type: vk::StructureType,
        p_next: *mut c_void,
        shader_float8: vk::Bool32,
        shader_float8_cooperative_matrix: vk::Bool32,
        chained: PhantomData<&'a ()>,
    }

    impl ShaderFloat8Features<'_> {
        const EXTENSION: &'static CStr = c"VK_EXT_shader_float8";
    }

    impl Default for ShaderFloat8Features<'_> {
        fn default() -> Self {
            Self {
                s_type: vk::StructureType::from_raw(1_000_567_000),
                p_next: std::ptr::null_mut(),
                shader_float8: vk::FALSE,
                shader_float8_cooperative_matrix: vk::FALSE,
                chained: PhantomData,
            }
        }
    }

    // SAFETY: the structure is the specification's, which extends both.
    unsafe impl vk::ExtendsDeviceCreateInfo for ShaderFloat8Features<'_> {}
    // SAFETY: as above.
    unsafe impl vk::ExtendsPhysicalDeviceFeatures2 for ShaderFloat8Features<'_> {}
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
            assert_eq!(has_all(&device, SHADERS), supports(SHADERS));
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
