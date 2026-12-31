//! The point of view a frame is drawn from, and what component systems take as
//! the viewer: plain numbers, so a server without a window has it too.

/// A camera description pushed from game code into the render thread.
///
/// The eye is f64 world space, as `Transform.position` and the editor
/// camera are: a planet's surface is millions of metres from the origin,
/// where f32 keeps only half a metre. The renderer draws it camera-relative.
///
/// Aspect ratio is computed automatically from the window dimensions at render
/// time, so you never need to update the camera just because a window resized.
#[derive(Clone, Copy, Debug)]
pub struct RenderCamera {
    /// The eye in world space.
    pub position: glam::DVec3,
    /// Which scene camera this is; `None` for a camera that is no scene
    /// object (the free camera, one made with [`Self::look_at`]). The frame
    /// draws with that object's lens and post-process, and a change of it is
    /// a camera cut, unless the view blends. Gameplay that pushes its own cameras sets it to have its
    /// switches between them cut.
    pub identity: Option<engine_backend::scene::CameraIdentity>,
    /// The cameras this one is mixed from while the view blends between some.
    pub blend: engine_backend::scene::CameraShares,
    /// The camera cuts the world had asked for when this camera was chosen
    /// (`Cx::cut_camera`, `game::camera_cut`). Choosing the frame's camera
    /// sets it; leave it 0 in a camera you make.
    pub cuts: u64,
    /// The coordinate space whose content alone the view shows, after a passage
    /// into it. `None` and 0 (the world) show everything.
    pub coordinate_space: Option<u32>,
    /// The view direction in world space.
    pub forward: glam::Vec3,
    /// The view's up in world space (over a planet, its local vertical).
    pub up: glam::Vec3,
    /// Vertical field of view in radians.
    pub fov_y: f32,
    pub near: f32,
    pub far: f32,
    /// Orthographic view: half the visible height in metres. `None` is the
    /// perspective view `fov_y` describes.
    pub orthographic_half_height: Option<f32>,
}

impl RenderCamera {
    /// The lens of the editor's camera object, which brings none of its own:
    /// vertical field of view, near and far.
    pub(crate) const PLAIN_LENS: (f32, f32, f32) = (std::f32::consts::FRAC_PI_4, 0.05, 2000.0);

    /// At `position` looking at `target`, with the default lens (45 degree
    /// field of view, 0.1 to 1000).
    pub fn look_at(position: glam::DVec3, target: glam::DVec3, up: glam::Vec3) -> Self {
        Self {
            position,
            identity: None,
            blend: Default::default(),
            cuts: 0,
            coordinate_space: None,
            forward: (target - position)
                .as_vec3()
                .normalize_or(glam::Vec3::NEG_Z),
            up,
            fov_y: std::f32::consts::FRAC_PI_4,
            near: 0.1,
            far: 1000.0,
            orthographic_half_height: None,
        }
    }

    /// Where it stands and looks, as component systems are told
    /// (`crate::host_view`).
    pub fn pose(&self) -> pulsar_component_lifecycle::ViewPose {
        pulsar_component_lifecycle::ViewPose {
            position: self.position.to_array(),
            forward: self.forward.to_array(),
            up: self.up.to_array(),
        }
    }

    /// The frame this camera sees, `aspect` (width over height) wide.
    #[cfg(feature = "client")]
    pub fn frame_view(&self, aspect: f32) -> engine_backend::subsystems::render::FrameView {
        use engine_backend::subsystems::render::{FrameProjection, FrameView};
        FrameView {
            coordinate_space: self.coordinate_space,
            identity: self.identity,
            blend: self.blend,
            cuts: self.cuts,
            eye: self.position,
            forward: self.forward.normalize_or(glam::Vec3::NEG_Z),
            up: self.up.normalize_or(glam::Vec3::Y),
            aspect,
            projection: match self.orthographic_half_height {
                Some(half_height) => FrameProjection::Orthographic { half_height },
                None => FrameProjection::Perspective {
                    fov_y: self.fov_y,
                    near: self.near,
                    far: self.far,
                },
            },
            crop: None,
        }
    }
}

impl Default for RenderCamera {
    fn default() -> Self {
        Self::look_at(
            glam::DVec3::new(0.0, 2.0, 8.0),
            glam::DVec3::ZERO,
            glam::Vec3::Y,
        )
    }
}
