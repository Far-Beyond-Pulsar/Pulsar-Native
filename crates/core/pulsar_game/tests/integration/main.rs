#![expect(clippy::disallowed_methods)]

mod component_event_routing;
mod failed_starts;
#[cfg(feature = "client")]
mod free_camera;
mod generated_project_compiles;
#[cfg(feature = "client")]
mod keycodes;
mod multiplayer;
mod net_bots;
mod rust_class;
#[cfg(feature = "client")]
mod session_lifecycle;
mod web_dependencies;
