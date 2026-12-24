//! What a headset needs of the editor's renderer: drawing from an eye the
//! runtime places, and picking and moving along rays from a hand instead of
//! pixels under a cursor.

use super::*;
use glam::Mat4;

/// An eye the headset places: the view this renderer draws from while set,
/// instead of its camera's.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EyeView {
    pub eye: DVec3,
    /// World-space view direction and up; together the eye's orientation,
    /// roll included.
    pub forward: Vec3,
    pub up: Vec3,
    /// The eye's own projection, off centre as headsets' are, with the
    /// engine's reversed, infinite depth.
    pub projection: Mat4,
    pub near: f32,
}

/// Something done along a ray from a hand.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RayAction {
    /// Select the object the ray hits first; nothing there clears the
    /// selection.
    Select {
        origin: DVec3,
        direction: Vec3,
    },
    /// Add that object to the selection, or take it out.
    Toggle {
        origin: DVec3,
        direction: Vec3,
    },
    /// Carry the selection this far (world space): one move, and one undo
    /// step, from the first of these to [`RayAction::EndMove`].
    Move {
        delta: DVec3,
    },
    EndMove,
}

impl HelioRenderer {
    /// Draw from `view` from now on (`None`: the camera's own again). The
    /// camera is kept at the eye, so what follows it (streaming, the ground
    /// under it) follows the head.
    pub fn set_eye_view(&mut self, view: Option<EyeView>) {
        if let Some(view) = view {
            self.cam.set_pose(view.eye, view.forward);
        } else if self.eye_view.is_some() {
            self.reset_taa_next_frame = true;
        }
        // The head always moves: every frame is drawn.
        self.keep_rendering = view.is_some();
        self.eye_view = view;
    }

    /// The first object a ray from `origin` hits: its point. `None` over
    /// empty space.
    pub fn editor_ray_hit(&self, origin: DVec3, direction: Vec3) -> Option<DVec3> {
        let inner = self.inner.as_ref()?;
        let scene = self.scene_store.read_traced();
        inner
            .interaction
            .placement_point(&scene.world, origin, direction, None)
    }

    /// Where to put something new that nobody gave a place: on what the middle
    /// of the view shows, or on what is under a point some metres ahead when
    /// that is far off or the sky. `None` when the view shows no ground.
    pub fn editor_view_point(&self) -> Option<[f64; 3]> {
        /// Metres to what is worth walking to, and ahead when nothing is.
        const NEAR: f64 = 50.0;
        const AHEAD: f64 = 8.0;
        let (eye, direction) = self.build_pick_ray(0.5, 0.5);
        let forward = direction.as_dvec3();
        let hit = self.editor_ray_hit(eye, direction);
        let point = match hit {
            Some(hit) if self.active_view.is_orthographic() || hit.distance(eye) < NEAR => hit,
            _ if self.active_view.is_orthographic() => {
                // A view from the side says nothing of how far away.
                let down = -forward.y;
                return (down > 0.5)
                    .then(|| (eye + forward * (eye.y / down)).with_y(0.0).to_array());
            }
            _ => eye + forward.with_y(0.0).normalize_or_zero() * AHEAD,
        };
        // On the floor before a wall, not in the wall.
        let before = point - forward * 0.5;
        let floor = self.editor_ray_hit(before, Vec3::NEG_Y);
        Some(floor.unwrap_or(before.with_y(0.0)).to_array())
    }

    /// Whether this renderer is built, on `device`.
    pub fn draws_on(&self, device: &wgpu::Device) -> bool {
        self.inner
            .as_ref()
            .is_some_and(|inner| inner.device == *device)
    }

    /// The scene this renderer draws, for another renderer of it (an eye's).
    pub fn shared_scene(&self) -> crate::scene::SharedScene {
        self.scene_store.clone()
    }

    /// The render pipeline the level asks for.
    pub fn render_pipeline_id(&self) -> Option<String> {
        self.requested_pipeline.get()
    }

    fn pick_along(&self, origin: DVec3, direction: Vec3) -> Option<pulsar_scenedb::Entity> {
        let inner = self.inner.as_ref()?;
        let store = self.scene_store.read_traced();
        let id = inner.interaction.pick(&store.world, origin, direction)?;
        store.world.entity_for(&id)
    }

    pub(super) fn handle_ray_action(&mut self, action: RayAction) {
        // A mouse gizmo drag owns the selection until its release.
        if self
            .inner
            .as_ref()
            .is_some_and(|inner| inner.interaction.is_dragging())
        {
            return;
        }
        match action {
            RayAction::Select { origin, direction } => {
                self.finish_pad_move();
                self.configure_gizmo_view();
                let hit = self.pick_along(origin, direction);
                let id = hit.and_then(|entity| {
                    self.scene_store
                        .read_traced()
                        .world
                        .stable_id_of(entity)
                        .map(str::to_owned)
                });
                self.select_object_atomic(id);
            }
            RayAction::Toggle { origin, direction } => {
                self.finish_pad_move();
                self.configure_gizmo_view();
                let Some(hit) = self.pick_along(origin, direction) else {
                    return;
                };
                let mut store = self.scene_store.write_traced();
                let mut selection = store.world.selection();
                match selection.iter().position(|entity| *entity == hit) {
                    Some(at) => {
                        selection.remove(at);
                    }
                    None => selection.push(hit),
                }
                store.world.select_all(&selection);
                drop(store);
                self.gizmo_dirty = true;
            }
            RayAction::Move { delta } => {
                let Some(inner) = self.inner.as_mut() else {
                    return;
                };
                let store = self.scene_store.read_traced();
                let started = !inner.interaction.is_nudging();
                if started && !inner.interaction.begin_nudge(&store.world) {
                    return;
                }
                self.gizmo_dirty |= inner.interaction.nudge_by(&store.world, delta);
                if started {
                    self.warn_if_selection_is_fixed(&store.world);
                }
            }
            RayAction::EndMove => self.finish_pad_move(),
        }
    }
}
