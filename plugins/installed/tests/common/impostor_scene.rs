//! The scenes the impostor tests (`impostor_acceptance.rs`) and the impostor
//! regression frames (`examples/impostor_regress.rs`) draw.
#![allow(dead_code)]

use std::collections::HashMap;

use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::EditorCameraState;
use engine_state::settings::ConfigValue;
use installed_plugins::lights_plugin::lights_component::LightType;
use installed_plugins::meshes_plugin::meshes_component::components::{
    MeshAssetPath, MeshGeometryKey, StaticMeshComponent, StaticMeshMaterialSlot,
    StaticMeshMaterialSlots,
};
use installed_plugins::meshes_plugin::meshes_component::mesh_cache::{
    ImportedSurfaceMaterial, MeshSection,
};
use ui_level_editor::commands::{execute_command, SceneCommand};
use ui_level_editor::scene_edit::{ObjectType, Transform};
use ui_level_editor::{LevelEditorState, SceneObjectData};

pub const SIZE: u32 = 512;
pub const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;
pub const RADIUS: f32 = 40.0;
/// The sun: low enough that the lit side keeps its colours.
pub const SUN: f32 = 4.0;

pub fn device() -> Option<(wgpu::Device, wgpu::Queue)> {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    let features = adapter.features() - wgpu::Features::EXPERIMENTAL_RAY_QUERY;
    pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: helio::required_wgpu_features(features),
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        experimental_features: helio::required_experimental_features(features),
        ..Default::default()
    }))
    .ok()
}

pub fn shipped_pipeline() -> String {
    use engine_backend::subsystems::render::helio_renderer::pipelines;
    pipelines::migrate_pipeline_id(pipelines::LEGACY_DEFAULT_PIPELINE.to_string())
}

/// How often the textured mesh repeats its texture around and down.
pub const TILES: [f32; 2] = [8.0, 4.0];

/// A bumpy sphere in two colours: a silhouette and relief an atlas has to
/// keep.
pub fn lumpy_mesh(impostor: bool) -> StaticMeshComponent {
    lumpy_mesh_of(impostor, 160, 240)
}

/// [`lumpy_mesh`] of `2 * rings * segments` triangles.
pub fn lumpy_mesh_of(impostor: bool, rings: u32, segments: u32) -> StaticMeshComponent {
    let point = |ring: u32, segment: u32| {
        let theta = std::f32::consts::PI * ring as f32 / rings as f32;
        let phi = std::f32::consts::TAU * (segment % segments) as f32 / segments as f32;
        let s = if ring == 0 || ring == rings {
            0.0
        } else {
            theta.sin()
        };
        let direction = glam::Vec3::new(s * phi.cos(), theta.cos(), s * phi.sin());
        let lump = 1.0 + 0.18 * (5.0 * phi).sin() * (6.0 * theta).sin() * s;
        direction * RADIUS * 0.82 * lump
    };
    let mut positions = Vec::new();
    for ring in 0..=rings {
        for segment in 0..=segments {
            positions.push(point(ring, segment));
        }
    }
    let stride = segments + 1;
    let mut indices = Vec::new();
    let mut sections = Vec::new();
    // The upper half in one slot, the lower in another.
    for half in 0..2u32 {
        let first = indices.len() as u32;
        for ring in half * rings / 2..(half + 1) * rings / 2 {
            for segment in 0..segments {
                let a = ring * stride + segment;
                let b = a + stride;
                indices.extend_from_slice(&[a, a + 1, b, a + 1, b + 1, b]);
            }
        }
        sections.push(MeshSection {
            first_index: first,
            index_count: indices.len() as u32 - first,
            material_slot: half,
        });
    }
    let mut normals = vec![glam::Vec3::ZERO; positions.len()];
    for triangle in indices.chunks_exact(3) {
        let [a, b, c] = [0, 1, 2].map(|i| positions[triangle[i] as usize]);
        let face = (b - a).cross(c - a);
        for &index in triangle {
            normals[index as usize] += face;
        }
    }
    let vertices: Vec<_> = positions
        .iter()
        .zip(&normals)
        .enumerate()
        .map(|(i, (position, normal))| {
            let (ring, segment) = (i as u32 / stride, i as u32 % stride);
            let uv = [
                segment as f32 / segments as f32 * TILES[0],
                ring as f32 / rings as f32 * TILES[1],
            ];
            let phi = std::f32::consts::TAU * segment as f32 / segments as f32;
            let tangent = [-phi.sin(), 0.0, phi.cos()];
            helio_mesh_api::PackedVertex::from_components(
                (*position).into(),
                normal
                    .normalize_or(position.normalize_or(glam::Vec3::Y))
                    .into(),
                uv,
                tangent,
                1.0,
            )
        })
        .collect();
    let slot = |color: [f32; 3]| StaticMeshMaterialSlot {
        surface_override: Some(ImportedSurfaceMaterial {
            base_color: [color[0], color[1], color[2], 1.0],
            roughness: 0.8,
            metallic: 0.0,
            emissive: [0.0; 3],
            emissive_intensity: 0.0,
            alpha: 1.0,
            ..Default::default()
        }),
        ..Default::default()
    };
    let content: u128 = 0x5eed_c0de_0000_0000_0000_0000_1afb_0001;
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::generated(content),
        geometry_key: MeshGeometryKey(content),
        material_slots: StaticMeshMaterialSlots {
            slots: vec![slot([0.8, 0.35, 0.1]), slot([0.1, 0.45, 0.8])],
        },
        mesh_sections: sections,
        vertices: vertices.into(),
        indices: indices.into(),
        bounds_local: [0.0, 0.0, 0.0, RADIUS],
        impostor,
        ..Default::default()
    }
}

pub fn add_object(state: &mut LevelEditorState, name: &str) -> String {
    add_object_at(state, name, Transform::default())
}

pub fn add_object_at(state: &mut LevelEditorState, name: &str, transform: Transform) -> String {
    execute_command(
        state,
        SceneCommand::AddObject {
            data: SceneObjectData {
                id: String::new(),
                name: name.to_string(),
                object_type: ObjectType::Empty,
                transform,
                visible: true,
                locked: false,
                parent: None,
                children: vec![],
                props: HashMap::new(),
                scene_path: String::new(),
                component_instances: None,
            },
            parent_id: None,
        },
    )
    .affected_ids
    .first()
    .cloned()
    .expect("AddObject creates an object")
}

pub fn scene(sphere: StaticMeshComponent) -> LevelEditorState {
    let mut state = LevelEditorState::new();
    let mesh = add_object(&mut state, "lumpy sphere");
    {
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&mesh).expect("object exists");
        pulsar_world_registry::attach_value(&mut world, object, sphere).expect("attach mesh");
    }
    add_sun(&mut state, Transform::default());
    state
}

/// A directional light turned by `transform`.
/// Returns the sun's object id.
pub fn add_sun(state: &mut LevelEditorState, transform: Transform) -> String {
    let sun = add_object_at(state, "sun", transform);
    assert!(
        execute_command(
            state,
            SceneCommand::AddComponent {
                id: sun.clone(),
                class_name: "LightComponent".into(),
                value: None,
            },
        )
        .changed
    );
    for (property, value) in [
        (
            "light_type",
            Box::new(LightType::Directional) as Box<dyn std::any::Any + Send>,
        ),
        ("intensity", Box::new(SUN)),
    ] {
        assert!(
            execute_command(
                state,
                SceneCommand::SetComponentProperty {
                    id: sun.clone(),
                    class_name: "LightComponent".into(),
                    component_index: 0,
                    prop_name: property.into(),
                    value,
                },
            )
            .changed,
            "light {property}"
        );
    }
    sun
}

/// A camera `radii` bounding radii from the mesh, a little above it.
pub fn camera(radii: f32) -> EditorCameraState {
    let distance = f64::from(RADIUS * radii);
    let height = distance / 3.0;
    EditorCameraState {
        position: [0.0, height, distance],
        yaw: 0.0,
        pitch: (-(height / distance)).atan() as f32,
    }
}

// --- traced impostor sun shadows (`impostors.traced_shadows`) ---

/// A project setting of the impostors for as long as this lives; dropping it
/// restores the shipped value (the settings are the process's).
pub struct ImpostorSetting(&'static str, ConfigValue);

impl ImpostorSetting {
    pub fn set(
        key: &'static str,
        value: impl Into<ConfigValue>,
        shipped: impl Into<ConfigValue>,
    ) -> Self {
        static REGISTERED: std::sync::Once = std::sync::Once::new();
        REGISTERED
            .call_once(|| pulsar_settings::register_all_settings(engine_state::global_config()));
        Self::write(key, value.into());
        Self(key, shipped.into())
    }

    fn write(key: &str, value: ConfigValue) {
        engine_state::settings::global_config()
            .owner_handle(engine_state::settings::NS_PROJECT, "impostors")
            .expect("the impostor settings")
            .set(key, value)
            .expect("set");
    }
}

impl Drop for ImpostorSetting {
    fn drop(&mut self) {
        Self::write(self.0, self.1.clone());
    }
}

pub fn traced_shadows(on: bool) -> ImpostorSetting {
    ImpostorSetting::set("traced_shadows", on, false)
}

/// A flat ground under the sphere, drawn and shadowed as triangles.
pub fn ground() -> StaticMeshComponent {
    let half = 8.0 * RADIUS;
    let positions = [
        [-half, 0.0, -half],
        [half, 0.0, -half],
        [half, 0.0, half],
        [-half, 0.0, half],
    ]
    .map(|p| [p[0], -RADIUS, p[2]]);
    let vertices: Vec<_> = positions
        .iter()
        .map(|p| {
            helio_mesh_api::PackedVertex::from_components(
                *p,
                [0.0, 1.0, 0.0],
                [0.0, 0.0],
                [1.0, 0.0, 0.0],
                1.0,
            )
        })
        .collect();
    let indices: Vec<u32> = vec![0, 2, 1, 0, 3, 2];
    let content: u128 = 0x5eed_c0de_0000_0000_0000_0000_1afb_0003;
    StaticMeshComponent {
        mesh_asset: MeshAssetPath::generated(content),
        geometry_key: MeshGeometryKey(content),
        material_slots: StaticMeshMaterialSlots {
            slots: vec![StaticMeshMaterialSlot {
                surface_override: Some(ImportedSurfaceMaterial {
                    base_color: [0.5, 0.5, 0.5, 1.0],
                    roughness: 0.9,
                    metallic: 0.0,
                    emissive: [0.0; 3],
                    emissive_intensity: 0.0,
                    alpha: 1.0,
                    ..Default::default()
                }),
                ..Default::default()
            }],
        },
        mesh_sections: vec![MeshSection {
            first_index: 0,
            index_count: 6,
            material_slot: 0,
        }],
        vertices: vertices.into(),
        indices: indices.into(),
        bounds_local: [0.0, -RADIUS, 0.0, half * std::f32::consts::SQRT_2],
        impostor: false,
        ..Default::default()
    }
}

/// [`scene`] with the sun from above, and a ground to receive the shadow.
pub fn shadowed_scene(with_ground: bool) -> LevelEditorState {
    let mut state = LevelEditorState::new();
    let mut meshes = vec![("lumpy sphere", lumpy_mesh(true))];
    if with_ground {
        meshes.push(("ground", ground()));
    }
    for (name, mesh) in meshes {
        let id = add_object(&mut state, name);
        let mut world = state.scene.world_mut();
        let object = world.entity_for(&id).expect("object exists");
        pulsar_world_registry::attach_value(&mut world, object, mesh).expect("attach mesh");
    }
    let mut sun = Transform::default();
    sun.rotation = [-50.0, 35.0, 0.0].into();
    add_sun(&mut state, sun);
    state
}

pub fn read_texture(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    aspect: wgpu::TextureAspect,
) -> Vec<u8> {
    let size = texture.size();
    let row = size.width * 4;
    let padded =
        row.div_ceil(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT) * wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("impostor-acceptance-readback"),
        size: (padded * size.height) as u64,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            aspect,
            ..texture.as_image_copy()
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded),
                rows_per_image: Some(size.height),
            },
        },
        wgpu::Extent3d {
            width: size.width,
            height: size.height,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |r| r.expect("map readback"));
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    let mapped = slice.get_mapped_range().expect("mapped range");
    let data = mapped
        .chunks_exact(padded as usize)
        .flat_map(|line| line[..row as usize].iter().copied())
        .collect();
    drop(mapped);
    buffer.unmap();
    data
}
