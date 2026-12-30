//! What a build target platform is to the engine.
//!
//! The engine knows no platform's tools. Each platform is a plugin that makes
//! one [`PlatformSupport`] registration, saying which targets it handles and
//! implementing, for them:
//!
//! - the **requirement checks**: the SDKs and tools a build needs, each found
//!   or missing with how to get it ([`Requirement`]), and what the user may
//!   have the editor install for one ([`Install`]);
//! - the **build settings** Cargo needs (compilers, linkers, environment);
//! - the **entry package** Cargo builds: the project holds no program, the
//!   platform that makes the binary gives it its entry point ([`entry`]);
//! - **packaging** a finished build into what a device installs;
//! - **device discovery** and **shipping**: running the game, on a device or
//!   here ([`ship_here`]).
//!
//! What a game uses that its players are asked about, such as a microphone, is
//! said by the plugin that uses it ([`DeviceUseRegistration`]) and declared by
//! the platform as it packages ([`device_uses`]).
//!
//! Publishing a packaged build to a store is a separate registration,
//! [`Publisher`].
//!
//! This crate owns that contract, what is shared by every implementation (the
//! device model and the editor's device list, the standard library target check, bounded
//! tool runs), and the calls the editor makes across all registered
//! platforms ([`missing_requirements`], [`scan`]). A target no plugin handles
//! builds with plain Cargo. What every build needs, whatever it targets, is the
//! language's toolchain ([`ToolchainCheck`]).

mod device_use;
pub mod entry;
pub mod folder;
mod host_program;
mod install;
mod local;
mod model;
pub mod notices;
mod publish;
mod registry;
mod requirement;
mod run;
mod shipped;
mod shipped_paths;
mod support;
pub mod tool;
mod toolchain;

pub use device_use::{DeviceUse, DeviceUseRegistration, device_uses};
pub use engine_state::build_config::{BuildProfile, PlatformFamily, TargetPlatform};
pub use host_program::{configured_rustc_wrapper, host_program};
pub use install::{Install, downloaded_program};
pub use local::{LIBRARY_PATH, build_library_path, ship_here};
pub use model::{Blocker, ConnectedDevice, DeviceKind, Readiness, THIS_DEVICE_ID};
pub use publish::{
    PublishBuild, PublishRequest, Publisher, PublisherState, Publishers, Publishing,
    check_publishers, publisher, publishers,
};
pub use registry::{Devices, connected_devices};
pub use requirement::{Requirement, RequirementState, ask, locked_version, std_target};
pub use run::{
    GameFailure, GameMetrics, GameOutput, GameSample, LaunchRequest, LineLevel, RunningGame,
    SAMPLE_EVERY, Tail, follow,
};
pub use shipped::{ShippedFilesRegistration, shipped_files};
pub use shipped_paths::{NO_SOURCE_PATHS, keep_paths_out, maker_paths_in};
pub use support::{
    BuildSettings, GameLibrary, GamePackage, PackageRequest, Packaging, PlatformSupport,
    Preparation, Scan, ShipOutcome, Shipment, Shipping, TargetContext, build_settings, scan,
    support_for,
};
pub use toolchain::{ToolchainCheck, missing_requirements, missing_text};
