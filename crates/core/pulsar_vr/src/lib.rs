//! VR's rules, with no GPU, UI or headset in them: what engine, editor and
//! plugin code share about panels in space and what hands point at.
//!
//! Positions are world metres in `f64` (levels can be planet sized). A pose
//! faces along its own -Z, with +X right and +Y up, as OpenXR's aim pose
//! does.

pub mod controls;
pub mod desktop;
pub mod dock;
pub mod panel;
pub mod pointer;
pub mod radial;
pub mod space;
pub mod view;

pub use dock::Dock;
pub use panel::{Anchor, Panel, PanelHit, PanelId, Panels};
pub use pointer::{Aim, PanelEvent, PanelEventKind, Pointer, PointerFrame, PointerTarget};
pub use space::{Hand, Handedness, Hands, Pose, Ray};
