//! VR's rules, with no GPU, UI or headset in them: what engine, editor and
//! plugin code share about panels in space and what hands point at. Reading a
//! headset through OpenXR is behind the `openxr` feature (`xr`), for the hosts
//! that run a session.
//!
//! Positions are world metres in `f64` (levels can be planet sized). A pose
//! faces along its own -Z, with +X right and +Y up, as OpenXR's aim pose
//! does.

pub mod controls;
pub mod desktop;
pub mod dock;
pub mod gamepad;
pub mod panel;
pub mod pointer;
pub mod radial;
pub mod seat;
pub mod space;
pub mod view;
#[cfg(all(
    feature = "openxr",
    not(any(target_arch = "wasm32", target_os = "ios"))
))]
pub mod xr;

pub use dock::Dock;
pub use panel::{Anchor, Panel, PanelHit, PanelId, Panels};
pub use pointer::{Aim, PanelEvent, PanelEventKind, Pointer, PointerFrame, PointerTarget};
pub use space::{Hand, Handedness, Hands, Pose, Ray};
