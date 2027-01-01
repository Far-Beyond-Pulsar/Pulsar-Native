//! What the running game can do here: for game code ([`report`]) and for
//! tools (`<game> --capabilities`).

use serde::Serialize;

/// What this build of a game can do on this computer.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Capabilities {
    /// The operating system, as [`std::env::consts::OS`] names it.
    pub os: &'static str,
    /// The processor architecture.
    pub architecture: &'static str,
    /// How many threads the processor runs at once.
    pub threads: usize,
    /// Whether this build can draw. A dedicated server cannot.
    pub rendering: bool,
    /// Whether the editor can change this game's code while it runs.
    pub hot_reload: bool,
    /// The graphics card in use. `None` before the game has one, and in a
    /// build that does not draw.
    pub graphics: Option<Graphics>,
}

/// The graphics card a game draws with.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Graphics {
    pub name: String,
    /// `Vulkan`, `Metal`, `Dx12` and so on.
    pub backend: String,
    /// `DiscreteGpu`, `IntegratedGpu`, `Cpu` and so on.
    pub kind: String,
    pub driver: String,
    /// Whether shaders can trace rays.
    pub ray_queries: bool,
    /// Whether the card's own time can be measured.
    pub timestamp_queries: bool,
    /// The longest side a texture can have, in texels.
    pub max_texture_size: u32,
}

#[cfg(feature = "client")]
static GRAPHICS: std::sync::Mutex<Option<Graphics>> = std::sync::Mutex::new(None);

#[cfg(feature = "client")]
impl Graphics {
    fn of(info: wgpu::AdapterInfo, features: wgpu::Features, limits: &wgpu::Limits) -> Self {
        Self {
            name: info.name,
            backend: format!("{:?}", info.backend),
            kind: format!("{:?}", info.device_type),
            driver: format!("{} {}", info.driver, info.driver_info)
                .trim()
                .to_owned(),
            ray_queries: features.contains(wgpu::Features::EXPERIMENTAL_RAY_QUERY),
            timestamp_queries: features.contains(wgpu::Features::TIMESTAMP_QUERY),
            max_texture_size: limits.max_texture_dimension_2d,
        }
    }
}

/// Say which device the game draws with: a host calls it when it has one.
#[cfg(feature = "client")]
pub(crate) fn drawing_with(device: &wgpu::Device) {
    let graphics = Graphics::of(device.adapter_info(), device.features(), &device.limits());
    *GRAPHICS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(graphics);
}

/// What the game can do, as far as it is known now.
pub fn report() -> Capabilities {
    Capabilities {
        os: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        threads: std::thread::available_parallelism().map_or(1, |n| n.get()),
        rendering: cfg!(feature = "client"),
        hot_reload: cfg!(feature = "hot-reload"),
        #[cfg(feature = "client")]
        graphics: GRAPHICS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone(),
        #[cfg(not(feature = "client"))]
        graphics: None,
    }
}

/// [`report`] for a tool, which starts no game: the graphics card is the one
/// the system offers by itself, with everything that card can do.
pub(crate) fn probe() -> Capabilities {
    #[cfg_attr(
        not(all(feature = "client", not(target_arch = "wasm32"))),
        expect(unused_mut)
    )]
    let mut report = report();
    #[cfg(all(feature = "client", not(target_arch = "wasm32")))]
    {
        let instance = wgpu::Instance::default();
        if let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) {
            report.graphics = Some(Graphics::of(
                adapter.get_info(),
                adapter.features(),
                &adapter.limits(),
            ));
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_says_what_this_build_and_computer_can_do() {
        let report = probe();
        assert_eq!(report.os, std::env::consts::OS);
        assert!(report.threads >= 1);
        assert_eq!(report.rendering, cfg!(feature = "client"));
        let json = serde_json::to_value(&report).unwrap();
        for key in ["architecture", "hot_reload", "graphics"] {
            assert!(json.get(key).is_some(), "{key}: {json}");
        }
        if let Some(graphics) = report.graphics {
            assert!(!graphics.name.is_empty() && graphics.max_texture_size >= 2048);
        }
    }

    #[test]
    fn a_tool_can_ask_a_game_for_the_report() {
        let options = crate::standalone::LaunchOptions::from_args(["--capabilities"]).unwrap();
        assert!(options.capabilities);
        let ran = crate::standalone::run_with(options, |_| Err("no game starts".into()));
        assert!(matches!(ran, Ok(None)), "no game is started");
    }
}
