//! The 3D view: the engine's renderer over a private scene.
//!
//! An editor says what stands in the scene ([`Stage`]); the meshes plugin
//! draws it, through an engine render runtime (`render_runtimes`) shown only
//! while the view is: no frame is drawn while it is hidden or nothing in it
//! changes, and it ends with the editor's tab. Sizes are lines in that scene
//! ([`Guides`]), drawn by the renderer like any other editor lines, so they
//! turn and hide with what they measure.
//!
//! The scene is a level file under `.pulsar/cache`, made and hydrated in an
//! editor task. Moving or resizing something writes the live scene; only
//! another mesh makes a new one.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_backend::scene::components::{StableId, Transform, TransformValue};
use engine_backend::scene::{RuntimeLevel, SharedScene, hierarchy_transform, new_scene};
use engine_backend::services::gpu_renderer::{GpuRenderer, GpuRendererBuilder};
use engine_backend::services::render_runtimes::{
    self, RuntimeDescription, RuntimeHandle, UpdateMode,
};
use engine_backend::subsystems::render::helio_renderer::{HelioEditorMailbox, pipelines};
use engine_backend::subsystems::render::{EditorCameraState, EditorLines};
use glam::{DVec3, Vec3};
use gpui::{
    App, Bounds, Context, FocusHandle, Focusable, InteractiveElement as _, IntoElement,
    KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent, ParentElement as _, Pixels, Point,
    Render, ScrollWheelEvent, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, SurfaceColorConversion, Task, WgpuSurfaceHandle, Window, canvas, div, px,
    wgpu_surface,
};
use helio::WorldVertex;
use pulsar_scenedb::World;
use rust_i18n::t;
use ui::ActiveTheme as _;
use ui_common::in_task::InTask as _;
use vehicles_assets::{Files as _, Reference};

use super::project::Project;

/// What one object of a stage looks like.
#[derive(Clone, Debug, PartialEq)]
pub enum Look {
    /// A mesh of the project.
    Mesh(Reference),
    /// The engine's cylinder standing up, 1 m wide and high at scale 1.
    Cylinder,
}

/// How far across the engine's primitive meshes are at scale 1, metres.
const PRIMITIVE: f32 = 200.0;

/// An object in the scene, metres and degrees.
#[derive(Clone, Debug, PartialEq)]
pub struct Prop {
    pub look: Look,
    pub position: Vec3,
    pub rotation: Vec3,
    pub scale: Vec3,
}

/// What stands in the scene and how it is measured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Stage {
    pub props: Vec<Prop>,
    /// Pairs of points.
    pub guides: Vec<[Vec3; 2]>,
    /// What the camera looks at, and the radius around it to keep in view.
    pub centre: Vec3,
    pub radius: f32,
}

// ── In the scene ────────────────────────────────────────────────────────────

/// The size guides of the scene it is in: scene data, on one entity of a
/// preview's own scene and of no other.
#[derive(Clone)]
pub struct Guides(Arc<Vec<WorldVertex>>);

const GUIDE: [f32; 4] = [1.0, 0.85, 0.2, 1.0];

impl Guides {
    fn new(lines: &[[Vec3; 2]]) -> Self {
        let ends = lines.iter().flatten();
        Self(Arc::new(
            ends.map(|p| WorldVertex::new(p.as_dvec3(), GUIDE))
                .collect(),
        ))
    }

    fn show(self, world: &mut World) {
        let held = world.query::<&Self>().next().map(|(entity, _)| entity);
        let entity = held.unwrap_or_else(|| world.spawn());
        world.insert(entity, self);
    }
}

/// Draws a scene's [`Guides`]; nothing in a scene without them. The plugin's
/// root registers it.
#[derive(Default)]
pub struct GuideLines {
    drawn: Option<Arc<Vec<WorldVertex>>>,
}

impl EditorLines for GuideLines {
    fn poll(&mut self, world: &World) -> Option<Vec<WorldVertex>> {
        let lines = world.query::<&Guides>().next().map(|(_, g)| g.0.clone());
        let same = match (&lines, &self.drawn) {
            (Some(now), Some(drawn)) => Arc::ptr_eq(now, drawn),
            (None, None) => true,
            _ => false,
        };
        if same {
            return None;
        }
        self.drawn.clone_from(&lines);
        Some(lines.map_or_else(Vec::new, |lines| lines.to_vec()))
    }
}

fn prop_id(index: usize) -> String {
    format!("prop{index}")
}

fn placed(prop: &Prop) -> TransformValue {
    let scale = match prop.look {
        Look::Mesh(_) => prop.scale,
        Look::Cylinder => prop.scale / PRIMITIVE,
    };
    TransformValue {
        position: prop.position.as_dvec3().to_array(),
        rotation: prop.rotation.to_array(),
        scale: scale.to_array(),
    }
}

/// Moves what stands in `world` to where `stage` has it.
fn place(stage: &Stage, world: &mut World) {
    let mut moves = Vec::new();
    for (entity, (id, now)) in world.query::<(&StableId, &Transform)>() {
        let at = (0..stage.props.len()).find(|i| id.as_str() == prop_id(*i));
        let Some(at) = at else { continue };
        let value = placed(&stage.props[at]);
        if now.load() != value {
            moves.push((entity, value));
        }
    }
    hierarchy_transform::write_transforms(world, &moves);
    Guides::new(&stage.guides).show(world);
}

fn object(id: &str, at: TransformValue, class: &str, data: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": id, "name": id, "object_type": "Empty", "visible": true, "locked": false,
        "parent": null, "children": [], "scene_path": id, "props": {},
        "transform": { "position": at.position, "rotation": at.rotation, "scale": at.scale },
        "component_instances": [
            { "index": 0, "class_name": class, "enabled": true, "data": data }
        ]
    })
}

fn matte(shade: f32) -> serde_json::Value {
    serde_json::json!({
        "base_color": [shade, shade, shade, 1.0], "metallic": 0.0, "roughness": 0.9,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0
    })
}

/// The stage as a level: a floor, the sun, the sky and the props, each drawn
/// by the plugin that owns it. `meshes` is the path of each prop's mesh.
fn level(stage: &Stage, meshes: &[String]) -> String {
    use serde_json::json;
    let at = |position: [f64; 3], rotation: [f32; 3], scale: [f32; 3]| TransformValue {
        position,
        rotation,
        scale,
    };
    let mesh = "StaticMeshComponent";
    let mut objects = vec![
        object(
            "floor",
            at([0.0, -0.5, 0.0], [0.0; 3], [0.2, 1.0 / PRIMITIVE, 0.2]),
            mesh,
            json!({ "mesh_asset": "meshes/primitives/SM_Cube.fbx", "movability": "Static",
                "legacy_material_override": matte(0.32) }),
        ),
        object(
            "sun",
            at([0.0, 20.0, 0.0], [-48.0, -35.0, 0.0], [1.0; 3]),
            "LightComponent",
            json!({ "general": { "light_type": "Directional" }, "intensity": { "intensity": 3 } }),
        ),
        object(
            "sky",
            at([0.0; 3], [0.0; 3], [1.0; 3]),
            "AtmosphereComponent",
            json!({ "clouds_enabled": false }),
        ),
    ];
    for (i, (prop, path)) in stage.props.iter().zip(meshes).enumerate() {
        let data = match prop.look {
            Look::Mesh(_) => json!({ "mesh_asset": path }),
            Look::Cylinder => json!({
                "mesh_asset": path, "legacy_material_override": matte(0.12)
            }),
        };
        objects.push(object(&prop_id(i), placed(prop), mesh, data));
    }
    json!({
        "version": "2.1", "objects": objects, "metadata": {}, "editor": {},
        "world_settings": { "physics_enabled": false }
    })
    .to_string()
}

// ── Making it ───────────────────────────────────────────────────────────────

/// Under the project's `.pulsar/cache/`: one small level a file being edited.
pub const CACHE_FOLDER: &str = "vehicle_preview";
const CACHE: engine_fs::disk_budget::Budget = engine_fs::disk_budget::Budget {
    max_bytes: 1 << 20,
    max_entries: 32,
    keep_newest: 8,
    min_idle: Duration::from_secs(60 * 60),
};

struct Built {
    engine: Arc<Mutex<GpuRenderer>>,
    scene: SharedScene,
    mailbox: Option<HelioEditorMailbox>,
    /// What stands in it.
    stage: Stage,
}

/// Makes the scene and its renderer. On a worker thread.
fn build(project: &Path, name: &str, stage: Stage) -> Result<Built, String> {
    let files = Project::at(project);
    let mesh = |prop: &Prop| match &prop.look {
        Look::Cylinder => Ok("meshes/primitives/SM_Cylinder.fbx".to_owned()),
        Look::Mesh(named) => files.path(named).ok_or_else(|| {
            let name = named.names().pop().unwrap_or_default();
            t!("Vehicles.View.NoMesh", name = name).to_string()
        }),
    };
    let meshes: Vec<_> = stage.props.iter().map(mesh).collect::<Result<_, _>>()?;
    let error = |e: &dyn std::fmt::Display| t!("Vehicles.View.Failed", why = e).to_string();

    let folder = project.join(".pulsar").join("cache").join(CACHE_FOLDER);
    engine_fs::virtual_fs::create_dir_all(&folder).map_err(|e| error(&e))?;
    let path = folder.join(format!("{name}.level.json"));
    let text = level(&stage, &meshes);
    engine_fs::virtual_fs::write_file_atomically(&path, text.as_bytes()).map_err(|e| error(&e))?;
    engine_fs::disk_budget::enforce(&folder, &CACHE);

    let scene = Arc::new(parking_lot::RwLock::new(new_scene()));
    // Waits for no mesh: the renderer shows it when it has been read.
    let prepared = RuntimeLevel::prepare_for_project(&path).map_err(|e| error(&e))?;
    {
        let world = &mut scene.write().world;
        RuntimeLevel::apply_prepared(prepared, world).map_err(|e| error(&e))?;
        Guides::new(&stage.guides).show(world);
    }
    let engine = GpuRendererBuilder::new(1, 1)
        .scene_db(scene.clone())
        .build();
    let mailbox = engine.editor_mailbox();
    pipelines::ensure_project_pipelines();
    if let Some(mailbox) = &mailbox {
        let shipped = pipelines::LEGACY_DEFAULT_PIPELINE.to_string();
        mailbox.set_render_pipeline(Some(pipelines::migrate_pipeline_id(shipped)));
        // Nothing in the scene moves by itself, so nothing is drawn for it.
        mailbox.set_viewport_realtime(false);
        mailbox.set_viewport_grid(false);
    }
    Ok(Built {
        engine: Arc::new(Mutex::new(engine)),
        scene,
        mailbox,
        stage,
    })
}

/// A scene being shown. Dropping it ends its renderer.
struct Live {
    scene: SharedScene,
    mailbox: Option<HelioEditorMailbox>,
    runtime: RuntimeHandle,
    stage: Stage,
    presence: Option<Subscription>,
    surface: Option<WgpuSurfaceHandle>,
    frames: Arc<AtomicU64>,
    refresh_millihertz: Arc<AtomicU32>,
    pump: ui_helio_viewport::PublishedFramePump,
}

impl Live {
    fn new(built: Built, origin: &'static str, label: String) -> Self {
        let description = RuntimeDescription {
            label: t!("Vehicles.View.Renderer").to_string(),
            origin,
            scene_label: label,
            priority: 0,
            mode: UpdateMode::WhenVisible,
        };
        Self {
            runtime: render_runtimes::global().create(description, built.engine),
            scene: built.scene,
            mailbox: built.mailbox,
            stage: built.stage,
            presence: None,
            surface: None,
            frames: Arc::default(),
            refresh_millihertz: Arc::default(),
            pump: ui_helio_viewport::PublishedFramePump::new(),
        }
    }

    fn create_surface(&mut self, window: &mut Window, cx: &App) {
        let surface = window.create_wgpu_surface_with_color_conversion(
            960,
            540,
            wgpu::TextureFormat::Rgba8UnormSrgb,
            SurfaceColorConversion::LinearToSrgb,
        );
        let Some(surface) = surface else {
            tracing::warn!("vehicles: no surface to draw into");
            return;
        };
        if surface.is_device_lost() {
            return;
        }
        let display = window.display(cx).or_else(|| cx.primary_display());
        let rate = display.and_then(|d| d.refresh_rate_millihertz());
        if let Some(rate) = rate.filter(|rate| *rate > 0) {
            self.refresh_millihertz.store(rate, Ordering::Relaxed);
        }
        self.runtime
            .set_output(Arc::new(ui_helio_viewport::SurfaceTarget::new(
                surface.clone(),
                self.frames.clone(),
                self.refresh_millihertz.clone(),
            )));
        self.surface = Some(surface);
    }
}

#[derive(Default)]
enum Slot {
    #[default]
    Unmade,
    Making {
        _task: Task<()>,
    },
    Shown(Box<Live>),
    Failed(SharedString),
}

// ── The view ────────────────────────────────────────────────────────────────

/// Radians per pixel dragged.
const TURN: f32 = 0.01;
/// An arrow key's turn.
const KEY_TURN: f32 = std::f32::consts::FRAC_PI_8;
const PITCH: (f32, f32) = (-1.45, 0.2);
/// How much closer or farther than all of it the camera goes.
const ZOOM: (f32, f32) = (0.3, 6.0);

/// A camera that looks at the stage's centre.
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

    fn camera(self, stage: &Stage, fov_y: f32, aspect: f32) -> EditorCameraState {
        let half = (fov_y * 0.5).tan() * aspect.clamp(0.1, 1.0);
        let distance = stage.radius.max(0.05) * 1.15 / half.atan().sin() * self.zoom;
        let (sin_yaw, cos_yaw) = f64::from(self.yaw).sin_cos();
        let (sin_pitch, cos_pitch) = f64::from(self.pitch).sin_cos();
        // The renderer's convention for where a camera looks.
        let forward = DVec3::new(sin_yaw * cos_pitch, sin_pitch, -cos_yaw * cos_pitch);
        let eye = stage.centre.as_dvec3() - forward * f64::from(distance);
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

/// The renderer's vertical field of view, radians.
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

pub struct Viewport {
    /// The plugin that owns the renderer.
    origin: &'static str,
    project: Option<PathBuf>,
    /// Its level's file name: one per file being edited.
    name: String,
    stage: Stage,
    slot: Slot,
    visible: bool,
    /// The stage waits to be written into the scene.
    stale: bool,
    orbit: Orbit,
    /// The camera last handed over.
    seen: Option<(Orbit, Stage, f32)>,
    dragged: Option<Point<Pixels>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    focus: FocusHandle,
}

impl Viewport {
    /// `file` is what is being edited, project-relative.
    pub fn new(
        origin: &'static str,
        project: Option<PathBuf>,
        file: &str,
        cx: &mut Context<Self>,
    ) -> Self {
        let safe = |c: char| if c.is_ascii_alphanumeric() { c } else { '_' };
        Self {
            origin,
            project,
            name: file.chars().map(safe).collect(),
            stage: Stage::default(),
            slot: Slot::Unmade,
            visible: false,
            stale: false,
            orbit: Orbit::OPENING,
            seen: None,
            dragged: None,
            bounds: Rc::default(),
            focus: cx.focus_handle(),
        }
    }

    pub fn show(&mut self, stage: Stage, cx: &mut Context<Self>) {
        if self.stage == stage {
            return;
        }
        let looks = |stage: &Stage| -> Vec<_> {
            stage.props.iter().map(|prop| prop.look.clone()).collect()
        };
        if looks(&self.stage) != looks(&stage) {
            self.slot = Slot::Unmade;
        }
        self.stage = stage;
        self.stale = true;
        self.make(cx);
        cx.notify();
    }

    /// Whether its editor is in front and shows it. The renderer is made when
    /// it is first shown.
    pub fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible != visible {
            self.visible = visible;
            self.dragged = None;
            if let Slot::Shown(live) = &self.slot {
                live.runtime.set_visible(visible);
            }
            self.make(cx);
            cx.notify();
        }
    }

    pub fn is_visible(&self) -> bool {
        self.visible
    }

    fn make(&mut self, cx: &mut Context<Self>) {
        if !self.visible || !matches!(self.slot, Slot::Unmade) || self.stage.props.is_empty() {
            return;
        }
        let Some(project) = self.project.clone() else {
            self.slot = Slot::Failed(t!("Vehicles.View.NoProject").to_string().into());
            return;
        };
        let (name, stage) = (self.name.clone(), self.stage.clone());
        let task = cx.in_task(
            TaskDescription::new(
                t!("Vehicles.Task.View").to_string(),
                "vehicles.editor",
                TaskDuration::Short,
            ),
            move |_| build(&project, &name, stage),
            |this, built, cx| {
                this.slot = match built {
                    Ok(built) => {
                        let live = Live::new(built, this.origin, this.name.clone());
                        live.runtime.set_visible(this.visible);
                        Slot::Shown(Box::new(live))
                    }
                    Err(why) => {
                        tracing::warn!("vehicles: {why}");
                        Slot::Failed(why.into())
                    }
                };
                (this.stale, this.seen) = (true, None);
                cx.notify();
            },
        );
        self.slot = Slot::Making { _task: task };
    }

    /// Hands the scene and the camera over, when they changed.
    fn hand_over(&mut self, cx: &mut Context<Self>) {
        let size = self.bounds.get().size;
        let aspect = f32::from(size.width).max(1.0) / f32::from(size.height).max(1.0);
        let Slot::Shown(live) = &mut self.slot else {
            return;
        };
        if self.stale {
            if live.stage == self.stage {
                self.stale = false;
            } else if let Some(mut scene) = live.scene.try_write() {
                place(&self.stage, &mut scene.world);
                live.stage = self.stage.clone();
                self.stale = false;
            } else {
                // The renderer is reading it: with the next frame.
                cx.notify();
            }
        }
        let now = (self.orbit, self.stage.clone(), aspect);
        if self.seen.as_ref() != Some(&now) {
            if let Some(mailbox) = &live.mailbox {
                let camera = self.orbit.camera(&self.stage, fov_y(), aspect);
                if self.seen.is_none() {
                    mailbox.queue_camera(camera);
                } else {
                    mailbox.move_camera(camera);
                }
            }
            self.seen = Some(now);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "left" => self.orbit.turn(-KEY_TURN, 0.0),
            "right" => self.orbit.turn(KEY_TURN, 0.0),
            "up" => self.orbit.turn(0.0, -KEY_TURN),
            "down" => self.orbit.turn(0.0, KEY_TURN),
            "f" => self.orbit = Orbit::OPENING,
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            self.dragged = None;
        } else if let Some(last) = self.dragged.replace(event.position) {
            let moved = event.position - last;
            self.orbit
                .turn(f32::from(moved.x) * TURN, -f32::from(moved.y) * TURN);
            cx.notify();
        }
    }
}

impl Focusable for Viewport {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for Viewport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Slot::Shown(live) = &mut self.slot {
            if live.presence.is_none() {
                live.presence = Some(ui_helio_viewport::follow_window(
                    live.runtime.clone(),
                    window,
                    cx,
                ));
            }
            if live.surface.is_none() {
                live.create_surface(window, cx);
            }
            if live.surface.is_some() {
                live.pump.start(live.frames.clone(), window, cx);
            }
        }
        self.hand_over(cx);
        let muted = cx.theme().muted_foreground;
        let note = |text: SharedString| {
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .text_sm()
                .text_color(muted)
                .child(text)
                .into_any_element()
        };
        let picture = match &self.slot {
            Slot::Shown(live) => div()
                .size_full()
                .children(live.surface.clone().map(|s| wgpu_surface(s).size_full()))
                .into_any_element(),
            Slot::Failed(why) => note(why.clone()),
            Slot::Unmade | Slot::Making { .. } => {
                note(t!("Vehicles.View.Opening").to_string().into())
            }
        };
        let (cell, id) = (self.bounds.clone(), cx.entity_id());
        div()
            .id("vehicle-view")
            .debug_selector(|| "vehicle-view".into())
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus)
            .cursor_grab()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    window.focus(&this.focus, cx);
                    this.dragged = Some(event.position);
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.dragged = None),
            )
            .on_mouse_move(cx.listener(|this, event, _, cx| this.drag(event, cx)))
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let by = f32::from(event.delta.pixel_delta(px(16.0)).y);
                this.orbit.zoom((-by * 0.002).clamp(-1.0, 1.0).exp());
                cx.stop_propagation();
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event, _, cx| this.key(event, cx)))
            .child(picture)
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
    use super::{EditorLines as _, GuideLines, Guides, Look, Orbit, Prop, Stage, level};
    use glam::{DVec3, Vec3};
    use pulsar_scenedb::World;

    fn stage() -> Stage {
        Stage {
            props: vec![Prop {
                look: Look::Cylinder,
                position: Vec3::new(0.0, 0.31, 0.0),
                rotation: Vec3::new(0.0, 0.0, 90.0),
                scale: Vec3::new(0.62, 0.2, 0.62),
            }],
            guides: vec![[Vec3::ZERO, Vec3::X]],
            centre: Vec3::new(0.0, 0.31, 0.0),
            radius: 0.35,
        }
    }

    #[::core::prelude::v1::test]
    fn guides_are_drawn_in_their_scene_once_and_in_no_other() {
        let (mut mine, other) = (World::new(), World::new());
        Guides::new(&stage().guides).show(&mut mine);
        let mut lines = GuideLines::default();
        assert_eq!(lines.poll(&mine).map(|l| l.len()), Some(2));
        assert!(lines.poll(&mine).is_none(), "nothing changed");
        Guides::new(&[]).show(&mut mine);
        assert_eq!(lines.poll(&mine).map(|l| l.len()), Some(0));
        assert!(GuideLines::default().poll(&other).is_none());
    }

    #[::core::prelude::v1::test]
    fn the_camera_looks_at_the_middle_from_far_enough() {
        let stage = stage();
        for aspect in [0.4, 1.0, 2.5] {
            let camera = Orbit::OPENING.camera(&stage, 0.8, aspect);
            let away = DVec3::from_array(camera.position) - stage.centre.as_dvec3();
            let half = (0.4f64.tan() * f64::from(aspect).min(1.0)).atan();
            assert!(away.length() * half.sin() > f64::from(stage.radius));
            assert!(away.y > 0.0, "from above");
        }
    }

    #[::core::prelude::v1::test]
    fn the_level_holds_what_the_stage_does() {
        let text = level(&stage(), &["wheel.mesh".into()]);
        let level: serde_json::Value = serde_json::from_str(&text).unwrap();
        let objects = level["objects"].as_array().unwrap();
        let wheel = objects.iter().find(|o| o["id"] == "prop0").unwrap();
        let data = &wheel["component_instances"][0]["data"];
        assert_eq!(data["mesh_asset"], "wheel.mesh");
        // 0.62 m across: the cylinder is 200 m at scale 1.
        let scale = wheel["transform"]["scale"][0].as_f64().unwrap();
        assert!((scale * 200.0 - 0.62).abs() < 1.0e-5);
    }
}
