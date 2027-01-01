//! UI Services
//!
//! Background services and managers that support UI functionality:
//! - GPU renderer for 3D viewports, and the render runtimes that own and
//!   draw every one of them

#[cfg(feature = "render")]
pub mod card_memory;
#[cfg(feature = "render")]
pub mod device_extensions;
#[cfg(feature = "render")]
pub mod device_loss;
#[cfg(not(target_arch = "wasm32"))]
pub mod game_line;
pub mod game_play;
#[cfg(feature = "render")]
pub mod gpu_clock;
#[cfg(feature = "render")]
pub mod gpu_renderer;
pub mod memory_owners;
#[cfg(feature = "render")]
pub mod memory_peaks;
#[cfg(any(feature = "render", feature = "pie"))]
pub mod pie_blit;
#[cfg(feature = "pie")]
pub mod pie_host;
#[cfg(feature = "render")]
pub mod render_runtimes;
pub mod scene_directory;
/// Borrowing the profiler's scopes while nothing records them.
pub mod scope_tap;
#[cfg(not(target_arch = "wasm32"))]
pub mod script_debug;
pub mod task_counters;
// What a renderer reports to the Problems panel (`pulsar_findings`).
#[cfg(feature = "render")]
pub mod renderer_findings;
#[cfg(feature = "render")]
pub mod vram;
#[cfg(feature = "render")]
pub mod vram_capture;

#[cfg(feature = "render")]
pub use gpu_renderer::GpuRenderer;
#[cfg(any(feature = "render", feature = "pie"))]
pub use pie_blit::PieBlit;
#[cfg(feature = "pie")]
pub use pie_host::{PieHost, PieLibraryCopy};
