//! A look at a private scene: the engine's renderer over a world an editor
//! owns, with an orbit camera.
//!
//! The editor makes the scene (a [`PreviewScene`], off the UI thread) and says
//! what to look at. The left button selects and moves objects through the
//! renderer's own picking and gizmo, and the view reports what was picked and
//! moved ([`PreviewEvent`]); the right button orbits. This view draws it through an engine render runtime that
//! draws only while the view is shown and something changed, and ends with the
//! view.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use engine_backend::scene::SharedScene;
use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use engine_backend::services::render_runtimes::{
    self, RuntimeDescription, RuntimeHandle, UpdateMode,
};
use engine_backend::subsystems::render::helio_renderer::{
    pipelines, HelioEditorMailbox, ViewportEdit,
};
use engine_backend::subsystems::render::{EditorCameraState, PendingPointerEvent};
use engine_backend::GizmoMode;
use glam::{DVec3, Vec3};
use gpui::{
    canvas, div, px, wgpu_surface, App, Bounds, Context, EventEmitter, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Point, Render, ScrollWheelEvent,
    Styled as _, Subscription, SurfaceColorConversion, WgpuSurfaceHandle, Window,
};
use pulsar_scene_model::SceneWorldExt as _;
use pulsar_scenedb::{Entity, World};

use crate::{follow_window, PublishedFramePump, SurfaceTarget};

/// What the user did to the scene.
#[derive(Clone, Debug, PartialEq)]
pub enum PreviewEvent {
    /// The object selected by a click, or none.
    Picked(Option<Entity>),
    /// Objects the gizmo moved, as the drag ended.
    Moved(Vec<Entity>),
}

type PointerQueue = Arc<Mutex<Vec<PendingPointerEvent>>>;

/// A scene and the renderer over it, ready to be shown.
pub struct PreviewScene {
    engine: Arc<Mutex<GpuRenderer>>,
    pub scene: SharedScene,
    mailbox: Option<HelioEditorMailbox>,
    pointer: Option<PointerQueue>,
}

impl PreviewScene {
    /// A renderer over `scene` with the engine's shipped pipeline. Reads and
    /// builds: call it from a task, not on the UI thread.
    pub fn new(scene: SharedScene) -> Self {
        let engine = GpuRendererBuilder::new(1, 1)
            .scene_db(scene.clone())
            .build();
        let mailbox = engine.editor_mailbox();
        let pointer = engine.pointer_event_queue();
        pipelines::ensure_project_pipelines();
        if let Some(mailbox) = &mailbox {
            let shipped = pipelines::LEGACY_DEFAULT_PIPELINE.to_string();
            mailbox.set_render_pipeline(Some(pipelines::migrate_pipeline_id(shipped)));
            // Nothing in a preview moves by itself, so nothing is drawn for it.
            mailbox.set_viewport_realtime(false);
        }
        Self {
            engine: Arc::new(Mutex::new(engine)),
            scene,
            mailbox,
            pointer,
        }
    }
}

struct Live {
    scene: SharedScene,
    mailbox: Option<HelioEditorMailbox>,
    pointer: Option<PointerQueue>,
    runtime: RuntimeHandle,
    presence: Option<Subscription>,
    surface: Option<WgpuSurfaceHandle>,
    frames: Arc<AtomicU64>,
    refresh_millihertz: Arc<AtomicU32>,
    pump: PublishedFramePump,
}

impl Live {
    fn create_surface(&mut self, window: &mut Window, cx: &App) {
        let surface = window.create_wgpu_surface_with_color_conversion(
            960,
            540,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            SurfaceColorConversion::LinearToSrgb,
        );
        let Some(surface) = surface.filter(|surface| !surface.is_device_lost()) else {
            tracing::warn!("preview: no surface to draw into");
            return;
        };
        let display = window.display(cx).or_else(|| cx.primary_display());
        if let Some(rate) = display
            .and_then(|d| d.refresh_rate_millihertz())
            .filter(|rate| *rate > 0)
        {
            self.refresh_millihertz.store(rate, Ordering::Relaxed);
        }
        self.runtime.set_output(Arc::new(SurfaceTarget::new(
            surface.clone(),
            self.frames.clone(),
            self.refresh_millihertz.clone(),
        )));
        self.surface = Some(surface);
    }
}

/// Radians per pixel dragged.
const TURN: f32 = 0.01;
const KEY_TURN: f32 = std::f32::consts::FRAC_PI_8;
const PITCH: (f32, f32) = (-1.45, 1.2);
/// How much closer or farther than all of it the camera goes.
const ZOOM: (f32, f32) = (0.2, 8.0);

/// A camera that looks at a point.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Orbit {
    yaw: f32,
    pitch: f32,
    /// Of the distance from which all of it is seen.
    zoom: f32,
}

impl Orbit {
    /// From ahead and to the side, a little from above.
    const OPENING: Self = Self {
        yaw: -0.7,
        pitch: -0.28,
        zoom: 1.0,
    };

    fn camera(self, centre: Vec3, radius: f32, fov_y: f32, aspect: f32) -> EditorCameraState {
        let half = (fov_y * 0.5).tan() * aspect.clamp(0.1, 1.0);
        let distance = radius.max(0.05) * 1.15 / half.atan().sin() * self.zoom;
        let (sin_yaw, cos_yaw) = f64::from(self.yaw).sin_cos();
        let (sin_pitch, cos_pitch) = f64::from(self.pitch).sin_cos();
        // The renderer's convention for where a camera looks.
        let forward = DVec3::new(sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch);
        let eye = centre.as_dvec3() - forward * f64::from(distance);
        EditorCameraState {
            position: eye.to_array(),
            yaw: self.yaw,
            pitch: self.pitch,
        }
    }

    fn turn(&mut self, yaw: f32, pitch: f32) {
        self.yaw = (self.yaw + yaw).rem_euclid(std::f32::consts::TAU);
        self.pitch = (self.pitch + pitch).clamp(PITCH.0, PITCH.1);
    }

    fn zoom(&mut self, by: f32) {
        self.zoom = (self.zoom * by).clamp(ZOOM.0, ZOOM.1);
    }
}

/// The project's vertical field of view, radians.
fn fov_y() -> f32 {
    let config = engine_state::settings::global_config();
    let set = config.get(
        engine_state::settings::NS_PROJECT,
        "rendering",
        "camera_fov_y_degrees",
    );
    set.ok()
        .and_then(|value| value.as_float().ok())
        .filter(|degrees| (5.0..170.0).contains(degrees))
        .map_or(45.0, |degrees| degrees as f32)
        .to_radians()
}

pub struct PreviewView {
    /// The plugin that owns the renderer.
    origin: &'static str,
    /// What the renderer is called in the runtimes list.
    renderer: String,
    /// What the scene is called there.
    scene_label: String,
    live: Option<Live>,
    visible: bool,
    centre: Vec3,
    radius: f32,
    orbit: Orbit,
    /// The camera last handed over.
    seen: Option<(Orbit, Vec3, f32, f32)>,
    dragged: Option<Point<Pixels>>,
    /// The left button went down here and has not come up.
    pressed: bool,
    /// The selection last reported or set.
    selected: Option<Entity>,
    gizmo: GizmoMode,
    /// Metres and degrees the gizmo moves in steps of; zeros for none.
    snap: (f32, f32),
    bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

impl PreviewView {
    pub fn new(
        origin: &'static str,
        renderer: String,
        scene_label: String,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            origin,
            renderer,
            scene_label,
            live: None,
            visible: false,
            centre: Vec3::ZERO,
            radius: 1.0,
            orbit: Orbit::OPENING,
            seen: None,
            dragged: None,
            pressed: false,
            selected: None,
            gizmo: GizmoMode::Translate,
            snap: (0.0, 0.0),
            bounds: Rc::default(),
            focus: cx.focus_handle(),
        }
    }

    /// Shows `scene`; the one shown before ends.
    pub fn set_scene(&mut self, scene: PreviewScene, cx: &mut Context<Self>) {
        let description = RuntimeDescription {
            label: self.renderer.clone(),
            origin: self.origin,
            scene_label: self.scene_label.clone(),
            priority: 0,
            mode: UpdateMode::WhenVisible,
        };
        let runtime = render_runtimes::global().create(description, scene.engine);
        runtime.set_visible(self.visible);
        if let Some(mailbox) = &scene.mailbox {
            mailbox.queue_gizmo(self.gizmo);
            mailbox.set_gizmo_snap_settings(self.snap.0, self.snap.1, 0.0);
        }
        self.selected = None;
        self.pressed = false;
        self.live = Some(Live {
            scene: scene.scene,
            mailbox: scene.mailbox,
            pointer: scene.pointer,
            runtime,
            presence: None,
            surface: None,
            frames: Arc::default(),
            refresh_millihertz: Arc::default(),
            pump: PublishedFramePump::new(),
        });
        self.seen = None;
        cx.notify();
    }

    /// The scene shown, to write into it.
    pub fn scene(&self) -> Option<&SharedScene> {
        self.live.as_ref().map(|live| &live.scene)
    }

    /// Draws the next frames: the scene was written from outside.
    pub fn redraw(&self) {
        if let Some(live) = &self.live {
            live.runtime.request_frames(3);
        }
    }

    pub fn gizmo(&self) -> GizmoMode {
        self.gizmo
    }

    pub fn set_gizmo(&mut self, mode: GizmoMode, cx: &mut Context<Self>) {
        self.gizmo = mode;
        if let Some(mailbox) = self.live.as_ref().and_then(|live| live.mailbox.as_ref()) {
            mailbox.queue_gizmo(mode);
        }
        self.redraw();
        cx.notify();
    }

    pub fn snapping(&self) -> bool {
        self.snap != (0.0, 0.0)
    }

    /// Moves in steps of `metres` and turns in steps of `degrees`.
    pub fn set_snap(&mut self, metres: f32, degrees: f32, cx: &mut Context<Self>) {
        self.snap = (metres, degrees);
        if let Some(mailbox) = self.live.as_ref().and_then(|live| live.mailbox.as_ref()) {
            mailbox.set_gizmo_snap_settings(metres, degrees, 0.0);
        }
        cx.notify();
    }

    /// Selects `entity` without reporting it back. False while the renderer is
    /// reading the scene: the caller tries again.
    pub fn select(&mut self, entity: Option<Entity>) -> bool {
        self.edit(|_| entity)
    }

    /// Writes into the scene and selects what `edit` returns, without reporting
    /// it back. Both under one lock: an edit that replaces the selected object
    /// never shows as the user having deselected it. False, with nothing done,
    /// while the renderer is reading the scene: the caller tries again.
    pub fn edit(&mut self, edit: impl FnOnce(&mut World) -> Option<Entity>) -> bool {
        let Some(live) = &self.live else {
            return false;
        };
        let Some(mut scene) = live.scene.try_write() else {
            return false;
        };
        let entity = edit(&mut scene.world);
        if scene.world.selected_entity() != entity {
            scene.world.select(entity);
        }
        drop(scene);
        self.selected = entity;
        self.redraw();
        true
    }

    /// Hands the pointer to the renderer, which picks and drags.
    fn point(&mut self, event: PendingPointerEvent) {
        let Some(live) = &self.live else {
            return;
        };
        let Some(queue) = &live.pointer else {
            return;
        };
        if let Ok(mut queue) = queue.lock() {
            if let PendingPointerEvent::MouseMove { .. } = event {
                // Only the latest position matters.
                if let Some(last @ PendingPointerEvent::MouseMove { .. }) = queue.last_mut() {
                    *last = event;
                } else {
                    queue.push(event);
                }
            } else {
                queue.push(event);
            }
        }
        live.runtime.request_frames(3);
    }

    fn normalized(&self, at: Point<Pixels>) -> (f32, f32) {
        let bounds = self.bounds.get();
        (
            (at.x - bounds.origin.x) / bounds.size.width.max(px(1.0)),
            (at.y - bounds.origin.y) / bounds.size.height.max(px(1.0)),
        )
    }

    fn release(&mut self) {
        if std::mem::take(&mut self.pressed) {
            self.point(PendingPointerEvent::LeftRelease);
        }
    }

    /// Reports what the last frames picked and moved.
    fn report(&mut self, cx: &mut Context<Self>) {
        let Some(live) = &self.live else {
            return;
        };
        let moved: Vec<Entity> = live
            .mailbox
            .iter()
            .flat_map(|mailbox| mailbox.take_edits())
            .filter_map(|edit| match edit {
                ViewportEdit::Moved(drag) => Some(drag.moved),
                ViewportEdit::Undo | ViewportEdit::Redo => None,
            })
            .flatten()
            .map(|(entity, _)| entity)
            .collect();
        let selected = live
            .scene
            .try_read()
            .map(|scene| scene.world.selected_entity());
        if let Some(selected) = selected.filter(|selected| *selected != self.selected) {
            self.selected = selected;
            cx.emit(PreviewEvent::Picked(selected));
        }
        if !moved.is_empty() {
            cx.emit(PreviewEvent::Moved(moved));
        }
    }

    /// What the camera turns around, and the radius to keep in view.
    pub fn look_at(&mut self, centre: Vec3, radius: f32, cx: &mut Context<Self>) {
        if (self.centre, self.radius) != (centre, radius) {
            (self.centre, self.radius) = (centre, radius);
            cx.notify();
        }
    }

    /// Back to the camera the view opened with.
    pub fn frame(&mut self, cx: &mut Context<Self>) {
        self.orbit = Orbit::OPENING;
        cx.notify();
    }

    /// Whether the view is in front; nothing is drawn while it is not.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible != visible {
            self.visible = visible;
            self.dragged = None;
            self.release();
            if let Some(live) = &self.live {
                live.runtime.set_visible(visible);
            }
            cx.notify();
        }
    }

    fn hand_over_camera(&mut self) {
        let size = self.bounds.get().size;
        let aspect = f32::from(size.width).max(1.0) / f32::from(size.height).max(1.0);
        let Some(live) = &self.live else {
            return;
        };
        let now = (self.orbit, self.centre, self.radius, aspect);
        if self.seen == Some(now) {
            return;
        }
        if let Some(mailbox) = &live.mailbox {
            let camera = self.orbit.camera(self.centre, self.radius, fov_y(), aspect);
            if self.seen.is_none() {
                mailbox.queue_camera(camera);
            } else {
                mailbox.move_camera(camera);
            }
        }
        self.seen = Some(now);
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "left" => self.orbit.turn(-KEY_TURN, 0.0),
            "right" => self.orbit.turn(KEY_TURN, 0.0),
            "up" => self.orbit.turn(0.0, -KEY_TURN),
            "down" => self.orbit.turn(0.0, KEY_TURN),
            "f" => self.orbit = Orbit::OPENING,
            "w" => self.set_gizmo(GizmoMode::Translate, cx),
            "e" => self.set_gizmo(GizmoMode::Rotate, cx),
            "r" => self.set_gizmo(GizmoMode::Scale, cx),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let (norm_x, norm_y) = self.normalized(event.position);
        if event.pressed_button != Some(MouseButton::Right) {
            self.point(PendingPointerEvent::MouseMove { norm_x, norm_y });
        }
        if event.pressed_button != Some(MouseButton::Right) {
            self.dragged = None;
        } else if let Some(last) = self.dragged.replace(event.position) {
            let moved = event.position - last;
            self.orbit
                .turn(f32::from(moved.x) * TURN, -f32::from(moved.y) * TURN);
            cx.notify();
        }
    }
}

impl EventEmitter<PreviewEvent> for PreviewView {}

impl Focusable for PreviewView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PreviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(live) = &mut self.live {
            if live.presence.is_none() {
                live.presence = Some(follow_window(live.runtime.clone(), window, cx));
            }
            if live.surface.is_none() {
                live.create_surface(window, cx);
            }
            if live.surface.is_some() {
                live.pump.start(live.frames.clone(), window, cx);
            }
        }
        self.hand_over_camera();
        self.report(cx);
        let surface = self.live.as_ref().and_then(|live| live.surface.clone());
        let (cell, id) = (self.bounds.clone(), cx.entity_id());
        div()
            .id("preview-view")
            .debug_selector(|| "preview-view".into())
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    let (norm_x, norm_y) = this.normalized(event.position);
                    this.pressed = true;
                    this.point(PendingPointerEvent::LeftClick { norm_x, norm_y });
                    cx.notify();
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.release()),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.release()),
            )
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.dragged = Some(event.position);
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, _: &MouseUpEvent, _, _| this.dragged = None),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.drag(event, cx)))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let by = f32::from(event.delta.pixel_delta(px(16.0)).y);
                this.orbit.zoom((-by * 0.002).clamp(-1.0, 1.0).exp());
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .children(surface.map(|surface| wgpu_surface(surface).size_full()))
            .child(
                canvas(
                    move |bounds, window, _| {
                        // The camera was placed for the old size.
                        if cell.replace(bounds) != bounds {
                            window.on_next_frame(move |_, cx| cx.notify(id));
                        }
                    },
                    |_, (), _, _| {},
                )
                .absolute()
                .inset_0(),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Orbit, PreviewView, KEY_TURN, PITCH, TURN, ZOOM};
    use engine_backend::GizmoMode;
    use glam::{DVec3, Vec3};
    use gpui::{
        point, px, size, AppContext as _, Bounds, Entity, KeyDownEvent, Keystroke, MouseButton,
        MouseMoveEvent, TestAppContext,
    };

    /// A view with no scene: what it does with input needs no renderer.
    fn view(cx: &mut TestAppContext) -> Entity<PreviewView> {
        cx.new(|cx| PreviewView::new("test", "renderer".into(), "scene".into(), cx))
    }

    #[::core::prelude::v1::test]
    fn turning_stays_within_a_circle_and_the_pitch_limits() {
        let mut orbit = Orbit::OPENING;
        orbit.turn(1.0, 10.0);
        assert!((orbit.yaw - 0.3).abs() < 1e-5, "{orbit:?}");
        assert_eq!(orbit.pitch, PITCH.1);
        orbit.turn(-0.5, -10.0);
        assert!(
            (orbit.yaw - (std::f32::consts::TAU - 0.2)).abs() < 1e-5,
            "{orbit:?}"
        );
        assert_eq!(orbit.pitch, PITCH.0);
    }

    #[::core::prelude::v1::test]
    fn zooming_moves_the_camera_along_its_view_within_limits() {
        let away = |orbit: Orbit| {
            let camera = orbit.camera(Vec3::ZERO, 1.0, 0.8, 1.0);
            DVec3::from_array(camera.position).length()
        };
        let mut orbit = Orbit::OPENING;
        let opening = away(orbit);
        orbit.zoom(2.0);
        assert!((away(orbit) - 2.0 * opening).abs() < 1e-4);
        orbit.zoom(1000.0);
        assert_eq!(orbit.zoom, ZOOM.1);
        orbit.zoom(0.0);
        assert_eq!(orbit.zoom, ZOOM.0);
    }

    #[::core::prelude::v1::test]
    fn the_camera_faces_the_middle() {
        let centre = Vec3::new(4.0, -1.0, 2.0);
        let mut orbit = Orbit::OPENING;
        orbit.turn(2.0, -0.4);
        let camera = orbit.camera(centre, 1.0, 0.8, 1.0);
        let to_centre = (centre.as_dvec3() - DVec3::from_array(camera.position)).normalize();
        let (yaw, pitch) = (f64::from(camera.yaw), f64::from(camera.pitch));
        let forward = DVec3::new(
            yaw.sin() * pitch.cos(),
            pitch.sin(),
            -yaw.cos() * pitch.cos(),
        );
        assert!(to_centre.dot(forward) > 0.9999, "{to_centre} {forward}");
    }

    #[gpui::test]
    fn keys_turn_the_camera_frame_it_and_choose_the_gizmo(cx: &mut TestAppContext) {
        let view = view(cx);
        let press = |cx: &mut TestAppContext, key: &str| {
            let event = KeyDownEvent {
                keystroke: Keystroke::parse(key).unwrap(),
                is_held: false,
                prefer_character_input: false,
            };
            view.update(cx, |view, cx| {
                view.key(&event, cx);
                (view.orbit, view.gizmo())
            })
        };
        let opening = Orbit::OPENING;
        let (orbit, _) = press(cx, "right");
        assert!(
            (orbit.yaw - (opening.yaw + KEY_TURN).rem_euclid(std::f32::consts::TAU)).abs() < 1e-5
        );
        let (orbit, _) = press(cx, "down");
        assert!(orbit.pitch > opening.pitch);
        let (orbit, _) = press(cx, "f");
        assert_eq!(orbit, opening);
        assert!(matches!(press(cx, "e").1, GizmoMode::Rotate));
        assert!(matches!(press(cx, "r").1, GizmoMode::Scale));
        assert!(matches!(press(cx, "w").1, GizmoMode::Translate));
        let (orbit, gizmo) = press(cx, "q");
        assert_eq!(orbit, opening);
        assert!(matches!(gizmo, GizmoMode::Translate));
    }

    #[gpui::test]
    fn only_a_right_drag_orbits_and_each_one_starts_anew(cx: &mut TestAppContext) {
        let view = view(cx);
        let to = |cx: &mut TestAppContext, x: f32, button: Option<MouseButton>| {
            let event = MouseMoveEvent {
                position: point(px(x), px(0.0)),
                pressed_button: button,
                ..Default::default()
            };
            view.update(cx, |view, cx| {
                view.drag(&event, cx);
                view.orbit.yaw
            })
        };
        let start = Orbit::OPENING.yaw.rem_euclid(std::f32::consts::TAU);
        // The first position of a drag is where it starts.
        assert_eq!(to(cx, 0.0, Some(MouseButton::Right)), Orbit::OPENING.yaw);
        let turned = to(cx, 10.0, Some(MouseButton::Right));
        assert!((turned - (start + 10.0 * TURN)).abs() < 1e-5, "{turned}");
        // Moving without the button, then dragging from far off, does not jump.
        assert_eq!(to(cx, 500.0, None), turned);
        assert_eq!(to(cx, 900.0, Some(MouseButton::Right)), turned);
    }

    #[gpui::test]
    fn a_position_is_a_fraction_of_the_view(cx: &mut TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, _| {
            view.bounds.set(Bounds {
                origin: point(px(100.0), px(50.0)),
                size: size(px(200.0), px(100.0)),
            });
            assert_eq!(view.normalized(point(px(150.0), px(125.0))), (0.25, 0.75));
            // Before it is laid out it has no size to divide by.
            view.bounds.set(Bounds::default());
            let (x, y) = view.normalized(point(px(0.0), px(0.0)));
            assert_eq!((x, y), (0.0, 0.0));
        });
    }

    #[::core::prelude::v1::test]
    fn the_camera_looks_at_the_middle_from_far_enough() {
        let centre = Vec3::new(1.0, 2.0, 3.0);
        for aspect in [0.4f32, 1.0, 2.5] {
            let camera = Orbit::OPENING.camera(centre, 0.5, 0.8, aspect);
            let away = DVec3::from_array(camera.position) - centre.as_dvec3();
            let half = (0.4f64.tan() * f64::from(aspect).min(1.0)).atan();
            assert!(away.length() * half.sin() > 0.5);
            assert!(away.y > 0.0, "from above");
        }
    }
}
