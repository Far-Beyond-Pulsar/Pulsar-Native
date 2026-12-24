//! The video memory of the card a device runs on, as the system accounts it
//! for this process: what a budget that follows the card is made from.
//!
//! DX12 asks DXGI for the device's own adapter, Vulkan `VK_EXT_memory_budget`.
//! Elsewhere (Metal, a browser, a driver without the extension) nothing can be
//! said. On a chip that shares the CPU's memory the figures are of that memory.

/// One reading. `used` counts this process alone; what others take is already
/// missing from `budget`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CardMemory {
    /// Bytes the process may use before the system moves its memory off the card.
    pub budget: u64,
    pub used: u64,
}

/// The card's memory now. A driver call of some microseconds: about once a
/// second is enough for a budget.
pub fn read(device: &wgpu::Device) -> Option<CardMemory> {
    #[cfg(windows)]
    if let Some(memory) = dx12::read(device) {
        return Some(memory);
    }
    #[cfg(any(windows, target_os = "linux"))]
    if let Some(memory) = vulkan::read(device) {
        return Some(memory);
    }
    let _ = device;
    None
}

#[cfg(windows)]
mod dx12 {
    use super::CardMemory;
    use parking_lot::Mutex;
    use wgpu::hal::api::Dx12;
    use windows::Win32::Foundation::LUID;
    use windows::Win32::Graphics::Dxgi::{
        CreateDXGIFactory1, IDXGIAdapter3, IDXGIFactory4, DXGI_MEMORY_SEGMENT_GROUP_LOCAL,
        DXGI_QUERY_VIDEO_MEMORY_INFO,
    };

    struct Adapter(LUID, IDXGIAdapter3);
    // SAFETY: DXGI adapters are free-threaded; the lock below orders the calls.
    unsafe impl Send for Adapter {}

    /// The adapter last asked, so that a reading makes no factory.
    static ADAPTER: Mutex<Option<Adapter>> = Mutex::new(None);

    pub(super) fn read(device: &wgpu::Device) -> Option<CardMemory> {
        // SAFETY: the guard is only read from, on a device `device` keeps alive.
        let id = unsafe { device.as_hal::<Dx12>()?.raw_device().GetAdapterLuid() };
        let mut held = ADAPTER.lock();
        if !held.as_ref().is_some_and(|a| a.0 == id) {
            // SAFETY: COM calls on the factory made here.
            let adapter = unsafe {
                let factory: IDXGIFactory4 = CreateDXGIFactory1().ok()?;
                factory.EnumAdapterByLuid(id).ok()?
            };
            *held = Some(Adapter(id, adapter));
        }
        let mut info = DXGI_QUERY_VIDEO_MEMORY_INFO::default();
        // SAFETY: a live adapter and a live struct to write into.
        unsafe {
            held.as_ref()?
                .1
                .QueryVideoMemoryInfo(0, DXGI_MEMORY_SEGMENT_GROUP_LOCAL, &mut info)
        }
        .ok()?;
        Some(CardMemory {
            budget: info.Budget,
            used: info.CurrentUsage,
        })
    }
}

#[cfg(any(windows, target_os = "linux"))]
mod vulkan {
    use super::CardMemory;
    use ash::vk;
    use wgpu::hal::api::Vulkan;

    pub(super) fn read(device: &wgpu::Device) -> Option<CardMemory> {
        // SAFETY: the guard is only read from, on a device `device` keeps alive.
        let hal = unsafe { device.as_hal::<Vulkan>() }?;
        let instance = hal.shared_instance();
        if !hal
            .enabled_device_extensions()
            .contains(&ash::ext::memory_budget::NAME)
            || instance.instance_api_version() < vk::API_VERSION_1_1
        {
            return None;
        }
        let mut budget = vk::PhysicalDeviceMemoryBudgetPropertiesEXT::default();
        let mut properties = vk::PhysicalDeviceMemoryProperties2::default().push_next(&mut budget);
        // SAFETY: the instance has Vulkan 1.1, whose function this is, and the
        // extension of the chained struct is on.
        unsafe {
            instance
                .raw_instance()
                .get_physical_device_memory_properties2(hal.raw_physical_device(), &mut properties);
        }
        let memory = properties.memory_properties;
        // The card's own heap: a small second one is a window the CPU sees.
        let heap = (0..memory.memory_heap_count as usize)
            .filter(|&heap| {
                memory.memory_heaps[heap]
                    .flags
                    .contains(vk::MemoryHeapFlags::DEVICE_LOCAL)
            })
            .max_by_key(|&heap| memory.memory_heaps[heap].size)?;
        Some(CardMemory {
            budget: budget.heap_budget[heap],
            used: budget.heap_usage[heap],
        })
    }
}
