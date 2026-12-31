//! E0: the tiled-residency MEASUREMENT harness (`docs/public/docs/engine-dev/memory/texture-streaming.md`,
//! "Measured"). It adds no sampling path and changes no shader the renderer uses.
//!
//! Question: if textures were held as visible 128x128 BC7 tiles instead of whole mip
//! levels (what the per-texture demand streaming holds today), how many fewer texture
//! bytes would be resident at the p95 frame?
//!
//! How, with the engine's own data and a measurement shader that lives in this file:
//!
//! 1. A project's level is hydrated into a SceneDB world exactly as the editor does
//!    (`RuntimeLevel::apply_prepared`); no renderer is created. Every enabled
//!    `StaticMeshComponent` gives its mesh file (loaded with the meshes plugin's own loader),
//!    its owner's world matrix (`hierarchy_transform::world_matrix_of`) and, per section,
//!    the material its slot draws with. A material graph's textures and their uses come
//!    from the materials plugin's own `graph::texture_assets` / `texture_uses`; a texture's
//!    size is its file header, capped by the group's `max_size` of the preset under test.
//! 2. Each frame of a scripted camera path draws all geometry twice at full resolution
//!    (depth prepass, reversed Z; then a pass with no colour output whose fragment shader,
//!    behind the same depth guard `texture_feedback.wgsl` uses, notes every texture the
//!    visible fragment reads). The note is the engine's: `needed_mip = floor(log2(rho))`
//!    with `rho` the larger of the two footprint axes in texels of the base level
//!    (`texture_demand.wgsl`). Besides that word per texture (atomicMin), the shader sets one
//!    bit per `(mip, 128-texel tile)` the pixel's bilinear taps reach at the finest level of
//!    a trilinear read (`main`), the next coarser (`coarse`) and one level finer (`fine`).
//!    The three bit sets are reduced on the GPU (atomicOr), read back once per frame, and the
//!    host keeps the history. Cost: one bit per tile of every mip of every texture, so it
//!    scales with the total tile count (N/8 bytes per set), not with textures x frame.
//! 3. The host then computes, per frame, the bytes the whole-level policy holds (the finest
//!    wanted level `needed - margin(1)`, no coarser than the coarse tier, held for the shrink
//!    delay, a texture nothing names for that long at the coarse tier) against the bytes of
//!    the touched tiles held for the same delay plus the same coarse tier. p50, p95 and max.
//!
//! Run (skips without `TILE_PROJECT` and `TILE_LEVEL`):
//!   TILE_PROJECT=<project dir> TILE_LEVEL=<level file> [TILE_PATH=walk|orbit|toward|spin]
//!   [TILE_PRESET=high|medium|ultra] [TILE_SECONDS=60] [TILE_HZ=10] [TILE_W=1920 TILE_H=1080]
//!   [TILE_FOV_DEG=60] [TILE_HOLD_S=4] [TILE_CSV=<file>]
//!   cargo test --release -p installed_plugins --test gpu_local tile_residency_probe:: -- --nocapture

use crate::common::session::session;

use installed_plugins as _;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::{RuntimeLevel, Visibility, attachments, hierarchy_transform};
use glam::{Mat4, Vec3};
use helio_textures::cooked_texture::TextureUse;
use installed_plugins::materials_plugin::materials_component::graph as material_graph;
use installed_plugins::meshes_plugin::meshes_component::components::StaticMeshComponent;
use installed_plugins::meshes_plugin::meshes_component::mesh_files::load_mesh_asset_upload;
use wgpu::util::DeviceExt;

const TILE: u32 = 128;
const BORDER: u32 = 4;
/// BC7: 16 bytes per 4x4 block.
const PAGE_PAYLOAD: u64 = (TILE as u64 / 4) * (TILE as u64 / 4) * 16;
const PAGE_BORDERED: u64 = ((TILE + 2 * BORDER) as u64 / 4) * ((TILE + 2 * BORDER) as u64 / 4) * 16;
const MAX_TEX_PER_DRAW: usize = 8;
const MAX_LEVELS: usize = 16;
/// u32 words of one texture's entry in the info buffer: base w, h, levels, tile bit base,
/// then (tile offset, tiles x, tiles y) per level.
const INFO_STRIDE: usize = 4 + 3 * MAX_LEVELS;
const SET_FINE: usize = 0;
const SET_MAIN: usize = 1;
const SET_COARSE: usize = 2;
const SET_ANISO: usize = 3;
const SETS: usize = 4;

const SHADER: &str = r#"
struct Frame { view_proj: mat4x4<f32>, total_words: u32, ntex: u32, tile: u32, pad: u32 };
struct Draw { model: mat4x4<f32>, ids: array<u32, 8>, count: u32, p0: u32, p1: u32, p2: u32 };
@group(0) @binding(0) var<uniform> frame: Frame;
@group(0) @binding(1) var<storage, read> draws: array<Draw>;
@group(1) @binding(0) var<storage, read> infos: array<u32>;
@group(1) @binding(1) var<storage, read_write> need: array<atomic<u32>>;
@group(1) @binding(2) var<storage, read_write> bits: array<atomic<u32>>;
@group(1) @binding(3) var<storage, read_write> stats: array<atomic<u32>>;
@group(1) @binding(4) var depth_tex: texture_depth_2d;

struct VOut {
    @builtin(position) @invariant pos: vec4<f32>,
    @location(0) uv: vec2<f32>,
    @location(1) @interpolate(flat) draw: u32,
};

@vertex
fn vs(@location(0) p: vec3<f32>, @location(1) uv: vec2<f32>, @builtin(instance_index) draw: u32) -> VOut {
    var out: VOut;
    out.pos = frame.view_proj * (draws[draw].model * vec4<f32>(p, 1.0));
    out.uv = uv;
    out.draw = draw;
    return out;
}

fn mark(which: u32, base: u32, tbase: u32, level: u32, uv: vec2<f32>) {
    let lb = base + 4u + level * 3u;
    let tiles_x = infos[lb + 1u];
    if tiles_x == 0u { return; }              // a level of the coarse tail: not tiled
    let w0 = infos[base];
    let h0 = infos[base + 1u];
    let size = vec2<i32>(i32(max(w0 >> level, 1u)), i32(max(h0 >> level, 1u)));
    let t = fract(uv) * vec2<f32>(size) - vec2<f32>(0.5);
    let x0 = i32(floor(t.x));
    let y0 = i32(floor(t.y));
    let offset = infos[lb];
    for (var j = 0; j < 2; j++) {
        for (var i = 0; i < 2; i++) {
            let x = ((x0 + i) % size.x + size.x) % size.x;
            let y = ((y0 + j) % size.y + size.y) % size.y;
            let tile = tbase + offset + u32(y / i32(frame.tile)) * tiles_x + u32(x / i32(frame.tile));
            atomicOr(&bits[which * frame.total_words + tile / 32u], 1u << (tile % 32u));
        }
    }
}

fn note(tid: u32, uv: vec2<f32>, dx: vec2<f32>, dy: vec2<f32>) {
    if tid >= frame.ntex { return; }
    let base = tid * 52u;
    let size = vec2<f32>(f32(infos[base]), f32(infos[base + 1u]));
    let levels = infos[base + 2u];
    let tbase = infos[base + 3u];
    let rho = max(length(dx * size), length(dy * size));
    if !(rho > 0.0) || rho > 1.0e30 { return; }     // the engine's rule (texture_demand.wgsl)
    let lam = log2(rho);
    let m0 = u32(clamp(floor(lam), 0.0, f32(levels - 1u)));
    if m0 < atomicLoad(&need[tid]) { atomicMin(&need[tid], m0); }
    mark(1u, base, tbase, m0, uv);
    if lam >= 0.0 && m0 + 1u < levels { mark(2u, base, tbase, m0 + 1u, uv); }
    if m0 >= 1u { mark(0u, base, tbase, m0 - 1u, uv); }

    // What an 8x anisotropic trilinear read touches (the default material sampler): the
    // level follows the minor axis, and the taps spread along the major axis.
    let rho_x = length(dx * size);
    let rho_y = length(dy * size);
    let major = max(rho_x, rho_y);
    let minor = max(min(rho_x, rho_y), 1.0e-6);
    let ratio = min(ceil(major / minor), 8.0);
    let lod_a = log2(max(major / ratio, minor));
    let ma = u32(clamp(floor(lod_a), 0.0, f32(levels - 1u)));
    if ma < atomicLoad(&need[frame.ntex + tid]) { atomicMin(&need[frame.ntex + tid], ma); }
    let axis = select(dy, dx, rho_x >= rho_y);
    for (var k = -1; k <= 1; k++) {
        let p = uv + axis * (0.5 * f32(k));
        mark(3u, base, tbase, ma, p);
        if lod_a >= 0.0 && ma + 1u < levels { mark(3u, base, tbase, ma + 1u, p); }
    }
}

@fragment
fn fs_note(in: VOut) {
    // Derivatives first, in uniform control flow.
    let dx = dpdx(in.uv);
    let dy = dpdy(in.uv);
    let d = textureLoad(depth_tex, vec2<i32>(in.pos.xy), 0);
    // Reversed Z: a fragment behind the frame's surface has the smaller depth.
    if in.pos.z < d * (1.0 - 2.0e-6) { return; }
    atomicAdd(&stats[0], 1u);
    let n = draws[in.draw].count;
    if n > 0u { atomicAdd(&stats[1], 1u); }
    for (var k = 0u; k < n; k++) {
        note(draws[in.draw].ids[k], in.uv, dx, dy);
    }
}
"#;

// ---------------------------------------------------------------------------
// Scene gathering
// ---------------------------------------------------------------------------

struct Tex {
    levels: Vec<(u32, u32)>,
    /// Bytes of the chain from level i to the end (BC7).
    chain: Vec<u64>,
    /// First level of the coarse tier (longest side <= coarse size): the floor.
    coarse: usize,
    tiles: Vec<(u32, u32)>,
    tile_offset: Vec<u32>,
    tile_total: u32,
    tbase: u32,
}

impl Tex {
    fn base_side(&self) -> u32 {
        self.levels[0].0.max(self.levels[0].1)
    }
    fn tail_bytes(&self) -> u64 {
        self.chain[self.coarse]
    }
}

fn level_bytes(w: u32, h: u32) -> u64 {
    u64::from(w.div_ceil(4)) * u64::from(h.div_ceil(4)) * 16
}

fn build_tex(native: (u32, u32), cap: u32, coarse_size: u32) -> Tex {
    let (mut w, mut h) = native;
    while cap != 0 && w.max(h) > cap {
        w = (w / 2).max(1);
        h = (h / 2).max(1);
    }
    let mut levels = vec![(w, h)];
    while levels.last().copied().unwrap() != (1, 1) {
        let (lw, lh) = *levels.last().unwrap();
        levels.push(((lw / 2).max(1), (lh / 2).max(1)));
    }
    assert!(levels.len() <= MAX_LEVELS, "{} levels", levels.len());
    let bytes: Vec<u64> = levels.iter().map(|&(w, h)| level_bytes(w, h)).collect();
    let mut chain = vec![0u64; levels.len() + 1];
    for i in (0..levels.len()).rev() {
        chain[i] = chain[i + 1] + bytes[i];
    }
    let coarse = levels
        .iter()
        .position(|&(w, h)| w.max(h) <= coarse_size)
        .unwrap_or(levels.len() - 1);
    let mut tiles = Vec::new();
    let mut tile_offset = Vec::new();
    let mut total = 0u32;
    for (i, &(w, h)) in levels.iter().enumerate() {
        tile_offset.push(total);
        if i < coarse {
            let t = (w.div_ceil(TILE), h.div_ceil(TILE));
            tiles.push(t);
            total += t.0 * t.1;
        } else {
            tiles.push((0, 0));
        }
    }
    Tex {
        levels,
        chain,
        coarse,
        tiles,
        tile_offset,
        tile_total: total,
        tbase: 0,
    }
}

struct DrawRec {
    model: Mat4,
    mesh: usize,
    section: (u32, u32),
    tids: Vec<u32>,
}

struct MeshRec {
    vertex_base: i32,
    sections: Vec<(u32, u32, u32)>,
    default_materials: Vec<String>,
}

struct Gathered {
    textures: Vec<(PathBuf, TextureUse, (u32, u32))>,
    verts: Vec<f32>,
    indices: Vec<u32>,
    meshes: Vec<MeshRec>,
    draws: Vec<DrawRec>,
    instances: usize,
    centroid: Vec3,
    notes: Vec<String>,
}

fn gather(project: &Path, level: &Path) -> (Gathered, Option<engine_backend::scene::EditorCamera>) {
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.display().to_string());
    let prepared = RuntimeLevel::prepare_for_project(level).expect("level prepares");
    let camera = prepared.editor_camera();
    let mut scene = engine_backend::scene::new_scene();
    RuntimeLevel::apply_prepared(prepared, &mut scene.world).expect("level applies");
    let world = &scene.world;

    let mut g = Gathered {
        textures: Vec::new(),
        verts: Vec::new(),
        indices: Vec::new(),
        meshes: Vec::new(),
        draws: Vec::new(),
        instances: 0,
        centroid: Vec3::ZERO,
        notes: Vec::new(),
    };
    let mut mesh_ids: HashMap<String, Option<usize>> = HashMap::new();
    let mut material_tids: HashMap<String, Vec<u32>> = HashMap::new();
    let mut tex_ids: HashMap<PathBuf, u32> = HashMap::new();
    let mut uv_sources: BTreeMap<String, usize> = BTreeMap::new();
    let mut missing_meshes = 0usize;
    let mut missing_textures = 0usize;
    let mut over_budget_materials = 0usize;
    let mut centroid_sum = Vec3::ZERO;

    for (_instance, owner, comp) in attachments::enabled_components::<StaticMeshComponent>(world) {
        if world.get::<Visibility>(owner).is_some_and(|v| !v.visible) {
            continue;
        }
        let Some(matrix) = hierarchy_transform::world_matrix_of(world, owner) else {
            continue;
        };
        let model = Mat4::from_cols_array(&matrix.to_cols_array().map(|v| v as f32));
        let asset = comp.mesh_asset.as_str().to_string();
        if asset.is_empty() {
            continue;
        }
        let mesh = *mesh_ids.entry(asset.clone()).or_insert_with(|| {
            let path = helio_component::subsystems::resolve_asset_path(project, &asset);
            let Some(upload) = load_mesh_asset_upload(&path) else {
                missing_meshes += 1;
                return None;
            };
            let vertex_base = (g.verts.len() / 5) as i32;
            for v in &upload.geometry.vertices {
                g.verts.extend_from_slice(&[
                    v.position[0],
                    v.position[1],
                    v.position[2],
                    v.tex_coords0[0],
                    v.tex_coords0[1],
                ]);
            }
            let index_base = g.indices.len() as u32;
            g.indices.extend_from_slice(&upload.geometry.indices);
            let sections = if upload.sections.is_empty() {
                vec![(index_base, upload.geometry.indices.len() as u32, 0)]
            } else {
                upload
                    .sections
                    .iter()
                    .map(|s| (index_base + s.first_index, s.index_count, s.material_slot))
                    .collect()
            };
            g.meshes.push(MeshRec {
                vertex_base,
                sections,
                default_materials: upload
                    .material_slots
                    .iter()
                    .map(|s| s.material_asset.clone())
                    .collect(),
            });
            Some(g.meshes.len() - 1)
        });
        let Some(mesh) = mesh else { continue };
        g.instances += 1;
        let translation = model.w_axis.truncate();
        centroid_sum += translation;
        let sections = g.meshes[mesh].sections.clone();
        for (first, count, slot) in sections {
            let slot_material = comp
                .material_slots
                .slots
                .get(slot as usize)
                .map(|s| s.effective_material_asset().to_string())
                .filter(|m| !m.trim().is_empty())
                .or_else(|| {
                    g.meshes[mesh]
                        .default_materials
                        .get(slot as usize)
                        .cloned()
                        .filter(|m| !m.trim().is_empty())
                });
            let mut tids = Vec::new();
            if let Some(material) = slot_material {
                if !material_tids.contains_key(&material) {
                    let mut found = Vec::new();
                    let path = helio_component::subsystems::resolve_asset_path(project, &material);
                    let file = if path.is_dir() {
                        path.join(helio_mats::asset::SHADER_GRAPH_FILE)
                    } else {
                        path
                    };
                    if let Ok(text) = std::fs::read_to_string(&file) {
                        if let Some(start) = text.find('{') {
                            if let Ok(doc) =
                                serde_json::from_str::<serde_json::Value>(&text[start..])
                            {
                                if let Some(graph) = doc.get("main_graph").and_then(|v| {
                                    serde_json::from_value::<psgc::GraphDescription>(v.clone()).ok()
                                }) {
                                    let uses = material_graph::texture_uses(&graph);
                                    for connection in &graph.connections {
                                        if connection.target_pin == "uv"
                                            || connection.target_pin == "uvs"
                                        {
                                            let kind = graph
                                                .nodes
                                                .get(&connection.source_node)
                                                .map(|n| n.node_type.clone())
                                                .unwrap_or_default();
                                            *uv_sources.entry(kind).or_default() += 1;
                                        }
                                    }
                                    for asset in
                                        material_graph::texture_assets(&graph).unwrap_or_default()
                                    {
                                        let tpath =
                                            material_graph::texture_path(&asset, Some(project));
                                        let use_ =
                                            uses.get(&asset).copied().unwrap_or(TextureUse::Color);
                                        let tid = match tex_ids.get(&tpath) {
                                            Some(&t) => {
                                                let entry = &mut g.textures[t as usize];
                                                entry.1 = entry.1.strongest(use_);
                                                Some(t)
                                            }
                                            None => match image::image_dimensions(&tpath) {
                                                Ok(dims) => {
                                                    let t = g.textures.len() as u32;
                                                    g.textures.push((tpath.clone(), use_, dims));
                                                    tex_ids.insert(tpath, t);
                                                    Some(t)
                                                }
                                                Err(_) => {
                                                    missing_textures += 1;
                                                    None
                                                }
                                            },
                                        };
                                        if let Some(t) = tid {
                                            if !found.contains(&t) {
                                                found.push(t);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if found.len() > MAX_TEX_PER_DRAW {
                        over_budget_materials += 1;
                        found.truncate(MAX_TEX_PER_DRAW);
                    }
                    material_tids.insert(material.clone(), found);
                }
                tids = material_tids[&material].clone();
            }
            g.draws.push(DrawRec {
                model,
                mesh,
                section: (first, count),
                tids,
            });
        }
    }
    if g.instances > 0 {
        g.centroid = centroid_sum / g.instances as f32;
    }
    g.notes.push(format!("meshes failed to load: {missing_meshes}; texture files unreadable: {missing_textures}; materials over {MAX_TEX_PER_DRAW} textures: {over_budget_materials}"));
    g.notes.push(format!("uv pin sources: {uv_sources:?}"));
    (g, camera)
}

fn pixels_f(width: u32, height: u32) -> f64 {
    f64::from(width) * f64::from(height)
}

/// One quad exactly filling the frame, uv 0..1, textured with a 4096 x 4096 colour texture.
fn synthetic_quad(width: u32, height: u32, fov: f32) -> Gathered {
    let distance = 10.0f32;
    let hh = distance * (fov * 0.5).tan();
    let hw = hh * width as f32 / height as f32;
    let z = -distance;
    #[rustfmt::skip]
    let verts = vec![
        -hw, -hh, z, 0.0, 1.0,
         hw, -hh, z, 1.0, 1.0,
         hw,  hh, z, 1.0, 0.0,
        -hw,  hh, z, 0.0, 0.0,
    ];
    Gathered {
        textures: vec![(PathBuf::new(), TextureUse::Color, (4096, 4096))],
        verts,
        indices: vec![0, 1, 2, 0, 2, 3],
        meshes: vec![MeshRec {
            vertex_base: 0,
            sections: vec![(0, 6, 0)],
            default_materials: Vec::new(),
        }],
        draws: vec![DrawRec {
            model: Mat4::IDENTITY,
            mesh: 0,
            section: (0, 6),
            tids: vec![0],
        }],
        instances: 1,
        centroid: Vec3::ZERO,
        notes: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Camera path
// ---------------------------------------------------------------------------

fn pose(
    kind: &str,
    t: f32,
    start: ([f64; 3], f32, f32),
    toward: Vec3,
    speed: f32,
) -> (Vec3, f32, f32) {
    let (p, yaw0, pitch0) = start;
    let eye0 = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
    let tau = std::f32::consts::TAU;
    match kind {
        // Worst case for a hold window: stand still and turn 90 degrees a second.
        "spin" => (eye0, yaw0 + tau * t / 4.0, pitch0 * 0.5),
        // Stand where the author left the editor camera and look all the way round.
        "orbit" => (
            eye0,
            yaw0 + tau * t / 60.0,
            pitch0 * 0.5 + 0.12 * (tau * t / 17.0).sin(),
        ),
        // Walk to the scene's centroid, looking about.
        "toward" => {
            let mut dir = toward - eye0;
            dir.y = 0.0;
            let distance = dir.length();
            let dir = dir.normalize_or(Vec3::NEG_Z);
            let heading = dir.x.atan2(-dir.z);
            // Arrive after 45 s, then stand at the centroid and keep looking about.
            let eye = eye0 + dir * (distance * (t / 45.0).min(1.0));
            (
                eye,
                heading + 0.6 * (tau * t / 20.0).sin(),
                -0.05 + 0.12 * (tau * t / 13.0).sin(),
            )
        }
        // Walk (`TILE_SPEED`, 1.2 m/s) along the editor camera's heading, looking about.
        _ => {
            let dir = Vec3::new(yaw0.sin(), 0.0, -yaw0.cos());
            let eye = eye0 + dir * (speed * t);
            (
                eye,
                yaw0 + 0.7 * (tau * t / 20.0).sin(),
                pitch0 * 0.4 + 0.15 * (tau * t / 13.0).sin(),
            )
        }
    }
}

fn direction(yaw: f32, pitch: f32) -> Vec3 {
    let (sy, cy) = yaw.sin_cos();
    let (sp, cp) = pitch.sin_cos();
    Vec3::new(sy * cp, sp, -cy * cp)
}

// ---------------------------------------------------------------------------
// Statistics
// ---------------------------------------------------------------------------

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let rank = ((p * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

fn summary(series: &[f64]) -> (f64, f64, f64) {
    let mut s = series.to_vec();
    s.sort_by(f64::total_cmp);
    (
        percentile(&s, 0.5),
        percentile(&s, 0.95),
        *s.last().unwrap_or(&0.0),
    )
}

fn mb(bytes: f64) -> f64 {
    bytes / (1024.0 * 1024.0)
}

fn bytes_of_u32(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

fn bytes_of_f32(values: &[f32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}

/// Per variant tile bookkeeping: the tiles touched in the last `hold` frames, counted per
/// texture, from sparse per-frame touch lists (no scan of the whole bit set per frame).
struct Held {
    hold: usize,
    last: Vec<i64>,
    lists: VecDeque<Vec<u32>>,
    per_tex: Vec<u32>,
    ever: Vec<bool>,
}

const NEVER: i64 = i64::MIN;

impl Held {
    fn new(tiles: usize, ntex: usize, hold: usize) -> Self {
        Self {
            hold,
            last: vec![NEVER; tiles],
            lists: VecDeque::new(),
            per_tex: vec![0; ntex],
            ever: vec![false; tiles],
        }
    }
    fn step(&mut self, frame: i64, touched: Vec<u32>, tex_of: &dyn Fn(u32) -> usize) {
        self.lists.push_back(touched);
        if self.lists.len() > self.hold {
            let old = self.lists.pop_front().unwrap();
            let old_frame = frame - self.hold as i64;
            for t in old {
                if self.last[t as usize] == old_frame {
                    self.per_tex[tex_of(t)] -= 1;
                    self.last[t as usize] = NEVER;
                }
            }
        }
        let list = self.lists.back().unwrap().clone();
        for t in list {
            if self.last[t as usize] == NEVER {
                self.per_tex[tex_of(t)] += 1;
            }
            self.last[t as usize] = frame;
            self.ever[t as usize] = true;
        }
    }
}

#[derive(Default)]
struct Series {
    whole_all: Vec<f64>,
    /// Whole levels held when the demand is what the anisotropic sampler reads.
    whole_a_all: Vec<f64>,
    whole_a_big: Vec<f64>,
    whole_big: Vec<f64>,
    /// Tile bytes (bordered pages) by variant (A, B, C), all and >= 2048.
    tile_all: [Vec<f64>; 4],
    tile_big: [Vec<f64>; 4],
    /// Same with payload-only pages.
    tilep_all: [Vec<f64>; 4],
    tilep_big: [Vec<f64>; 4],
    pages_big: [Vec<f64>; 4],
    pages_all: [Vec<f64>; 4],
}

// ---------------------------------------------------------------------------
// The probe
// ---------------------------------------------------------------------------

#[test]
fn tile_residency_probe() {
    let _session = session();
    // TILE_SELFTEST=1: one 4096 x 4096 quad filling the frame, whose tile counts are known.
    let selftest = std::env::var("TILE_SELFTEST").is_ok();
    let (project, level) = match (std::env::var("TILE_PROJECT"), std::env::var("TILE_LEVEL")) {
        (Ok(project), Ok(level)) => (project, level),
        _ if selftest => (String::new(), String::new()),
        _ => {
            eprintln!("TILE_PROJECT/TILE_LEVEL unset; skipping");
            return;
        }
    };
    let env_f = |k: &str, d: f64| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse::<f64>().ok())
            .unwrap_or(d)
    };
    let env_s = |k: &str, d: &str| std::env::var(k).unwrap_or_else(|_| d.to_string());
    let (width, height) = (
        env_f("TILE_W", 1920.0) as u32,
        env_f("TILE_H", 1080.0) as u32,
    );
    let seconds = env_f("TILE_SECONDS", 60.0) as f32;
    let hz = env_f("TILE_HZ", 10.0) as f32;
    let hold_s = env_f("TILE_HOLD_S", 4.0);
    let fov = (env_f("TILE_FOV_DEG", 60.0) as f32).to_radians();
    let preset = env_s("TILE_PRESET", "high");
    let path_kind = env_s("TILE_PATH", "walk");
    let walk_speed = env_f("TILE_SPEED", 1.2) as f32;
    // The built-in presets of `helio_textures::texture_groups` (color, normal, data
    // `max_size`; 0 is no limit): medium 2048/2048/1024, high 4096/4096/2048, ultra none.
    let caps: [u32; 3] = match preset.as_str() {
        "medium" => [2048, 2048, 1024],
        "ultra" => [0, 0, 0],
        _ => [4096, 4096, 2048],
    };
    let coarse_size = helio_textures::texture_groups::group_values("color")
        .coarse_size
        .max(1);

    let project_dir = PathBuf::from(&project);
    let t0 = std::time::Instant::now();
    let (g, editor_camera) = if selftest {
        (synthetic_quad(width, height, fov), None)
    } else {
        gather(&project_dir, Path::new(&level))
    };
    eprintln!(
        "TILE gather {:.1}s: instances={} draws={} meshes={} textures={} verts={} tris={}",
        t0.elapsed().as_secs_f32(),
        g.instances,
        g.draws.len(),
        g.meshes.len(),
        g.textures.len(),
        g.verts.len() / 5,
        g.indices.len() / 3
    );
    for note in &g.notes {
        eprintln!("TILE note: {note}");
    }
    assert!(!g.draws.is_empty(), "the level has no static meshes");

    // Textures: sizes under the preset's cap, tile layout, bit ranges.
    let mut textures: Vec<Tex> = g
        .textures
        .iter()
        .map(|(_path, use_, dims)| {
            let cap = match use_ {
                TextureUse::Color => caps[0],
                TextureUse::Normal => caps[1],
                TextureUse::Data => caps[2],
            };
            build_tex(*dims, cap, coarse_size)
        })
        .collect();
    let mut cursor = 0u32;
    for t in &mut textures {
        t.tbase = cursor;
        cursor += t.tile_total.div_ceil(32) * 32;
    }
    let total_tiles = cursor as usize;
    let total_words = total_tiles.div_ceil(32).max(1);
    let ntex = textures.len();
    let tile_starts: Vec<u32> = textures.iter().map(|t| t.tbase).collect();
    let tex_of = move |tile: u32| -> usize { tile_starts.partition_point(|&s| s <= tile) - 1 };

    // GPU.
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor());
    let Ok(adapter) = pollster::block_on(instance.request_adapter(&Default::default())) else {
        assert!(
            std::env::var("PULSAR_REQUIRE_GPU").as_deref() != Ok("1"),
            "no adapter"
        );
        eprintln!("no adapter; skipping");
        return;
    };
    eprintln!("TILE adapter {:?}", adapter.get_info().name);
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("tile residency probe"),
        required_limits: adapter.limits(),
        ..Default::default()
    }))
    .unwrap();
    device.on_uncaptured_error(Arc::new(|error| panic!("TILE WGPU ERROR: {error}")));

    // Info buffer.
    let mut info = vec![0u32; ntex.max(1) * INFO_STRIDE];
    for (i, t) in textures.iter().enumerate() {
        let b = i * INFO_STRIDE;
        info[b] = t.levels[0].0;
        info[b + 1] = t.levels[0].1;
        info[b + 2] = t.levels.len() as u32;
        info[b + 3] = t.tbase;
        for l in 0..t.levels.len() {
            info[b + 4 + l * 3] = t.tile_offset[l];
            info[b + 4 + l * 3 + 1] = t.tiles[l].0;
            info[b + 4 + l * 3 + 2] = t.tiles[l].1;
        }
    }
    let info_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("info"),
        contents: &bytes_of_u32(&info),
        usage: wgpu::BufferUsages::STORAGE,
    });
    let need_size = (ntex.max(1) * 8) as u64;
    let bits_size = (SETS * total_words * 4) as u64;
    let storage_rw =
        wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC | wgpu::BufferUsages::COPY_DST;
    let need_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("need"),
        size: need_size,
        usage: storage_rw,
        mapped_at_creation: false,
    });
    let bits_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("bits"),
        size: bits_size,
        usage: storage_rw,
        mapped_at_creation: false,
    });
    let stats_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("stats"),
        size: 16,
        usage: storage_rw,
        mapped_at_creation: false,
    });
    let readback_size = need_size + bits_size + 16;
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("readback"),
        size: readback_size,
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });

    // Geometry.
    let vertex_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("vertices"),
        contents: &bytes_of_f32(&g.verts),
        usage: wgpu::BufferUsages::VERTEX,
    });
    let index_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("indices"),
        contents: &bytes_of_u32(&g.indices),
        usage: wgpu::BufferUsages::INDEX,
    });
    let mut draw_words: Vec<u8> = Vec::with_capacity(g.draws.len() * 112);
    for d in &g.draws {
        draw_words.extend(bytes_of_f32(&d.model.to_cols_array()));
        let mut ids = [0u32; MAX_TEX_PER_DRAW];
        for (i, t) in d.tids.iter().enumerate() {
            ids[i] = *t;
        }
        draw_words.extend(bytes_of_u32(&ids));
        draw_words.extend(bytes_of_u32(&[d.tids.len() as u32, 0, 0, 0]));
    }
    let draws_buf = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("draws"),
        contents: &draw_words,
        usage: wgpu::BufferUsages::STORAGE,
    });
    let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("frame"),
        size: 80,
        usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("depth"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Depth32Float,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let depth_view = depth.create_view(&Default::default());

    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("tile probe"),
        source: wgpu::ShaderSource::Wgsl(SHADER.into()),
    });
    let bgl0 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: true },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let storage = |binding: u32, read_only: bool| wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    };
    let bgl1 = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: None,
        entries: &[
            storage(0, true),
            storage(1, false),
            storage(2, false),
            storage(3, false),
            wgpu::BindGroupLayoutEntry {
                binding: 4,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Depth,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
        ],
    });
    let layout_pre = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&bgl0)],
        immediate_size: 0,
    });
    let layout_note = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: None,
        bind_group_layouts: &[Some(&bgl0), Some(&bgl1)],
        immediate_size: 0,
    });
    let vertex_layouts = [Some(wgpu::VertexBufferLayout {
        array_stride: 20,
        step_mode: wgpu::VertexStepMode::Vertex,
        attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2],
    })];
    let vertex_state = || wgpu::VertexState {
        module: &module,
        entry_point: Some("vs"),
        compilation_options: Default::default(),
        buffers: &vertex_layouts,
    };
    let primitive = wgpu::PrimitiveState {
        cull_mode: None,
        ..Default::default()
    };
    let prepass = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("prepass"),
        layout: Some(&layout_pre),
        vertex: vertex_state(),
        fragment: None,
        primitive,
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(true),
            depth_compare: Some(helio_core::depth::NEARER),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let note_pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("note"),
        layout: Some(&layout_note),
        vertex: vertex_state(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs_note"),
            compilation_options: Default::default(),
            targets: &[],
        }),
        primitive,
        depth_stencil: Some(wgpu::DepthStencilState {
            format: wgpu::TextureFormat::Depth32Float,
            depth_write_enabled: Some(false),
            depth_compare: Some(wgpu::CompareFunction::Always),
            stencil: Default::default(),
            bias: Default::default(),
        }),
        multisample: Default::default(),
        multiview_mask: None,
        cache: None,
    });
    let group0 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl0,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: frame_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: draws_buf.as_entire_binding(),
            },
        ],
    });
    let group1 = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: None,
        layout: &bgl1,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: info_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: need_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 2,
                resource: bits_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 3,
                resource: stats_buf.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 4,
                resource: wgpu::BindingResource::TextureView(&depth_view),
            },
        ],
    });

    // Host state.
    let frames = if selftest { 3 } else { (seconds * hz) as usize };
    let hold = (hold_s * f64::from(hz)).round().max(1.0) as usize;
    let start = editor_camera
        .map(|c| (c.position, c.yaw, c.pitch))
        .unwrap_or(([0.0, 2.0, 0.0], 0.0, 0.0));
    eprintln!(
        "TILE camera start={:?} path={path_kind} frames={frames} hz={hz} hold={hold} frames ({hold_s}s) preset={preset} caps={caps:?} coarse={coarse_size} {width}x{height} fov={:.0}deg",
        start,
        fov.to_degrees()
    );

    let bytes_native: u64 = textures.iter().map(|t| t.chain[0]).sum();
    let big = |t: &Tex| t.base_side() >= 2048;
    let big_count = textures.iter().filter(|t| big(t)).count();
    let big_bytes: u64 = textures.iter().filter(|t| big(t)).map(|t| t.chain[0]).sum();

    let hold_values = [1usize, hold];
    let mut held: Vec<[Held; 4]> = hold_values
        .iter()
        .map(|&h| {
            [
                Held::new(total_tiles, ntex, h),
                Held::new(total_tiles, ntex, h),
                Held::new(total_tiles, ntex, h),
                Held::new(total_tiles, ntex, h),
            ]
        })
        .collect();
    let mut want_hist: VecDeque<Vec<u8>> = VecDeque::new();
    let mut want_a_hist: VecDeque<Vec<u8>> = VecDeque::new();
    let mut series: Vec<Series> = hold_values.iter().map(|_| Series::default()).collect();
    let mut stats_px: Vec<(f64, f64)> = Vec::new();
    let mut csv = String::from(
        "frame,hold,whole_all,whole_big,tileA_all,tileA_big,tileB_all,tileB_big,tileC_all,tileC_big,pagesA_big,pagesA_all\n",
    );
    let fill = vec![0xFFu8; need_size as usize];
    let run_start = std::time::Instant::now();

    for f in 0..frames {
        let t = f as f32 / hz;
        let (eye, yaw, pitch) = if selftest {
            (Vec3::ZERO, 0.0, 0.0)
        } else {
            pose(&path_kind, t, start, g.centroid, walk_speed)
        };
        let forward = direction(yaw, pitch);
        // glam 0.3x deprecates these two in favour of `camera::rh`; the matrices are the same.
        #[expect(deprecated)]
        let view = Mat4::look_to_rh(eye, forward, Vec3::Y);
        #[expect(deprecated)]
        let proj = Mat4::perspective_infinite_reverse_rh(fov, width as f32 / height as f32, 0.1);
        let view_proj = proj * view;
        let mut frame_bytes = bytes_of_f32(&view_proj.to_cols_array());
        frame_bytes.extend(bytes_of_u32(&[total_words as u32, ntex as u32, TILE, 0]));
        queue.write_buffer(&frame_buf, 0, &frame_bytes);
        queue.write_buffer(&need_buf, 0, &fill);

        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.clear_buffer(&bits_buf, 0, None);
        encoder.clear_buffer(&stats_buf, 0, None);
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("prepass"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: Some(wgpu::Operations {
                        load: wgpu::LoadOp::Clear(helio_core::depth::CLEAR),
                        store: wgpu::StoreOp::Store,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&prepass);
            pass.set_bind_group(0, &group0, &[]);
            pass.set_vertex_buffer(0, vertex_buf.slice(..));
            pass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            for (i, d) in g.draws.iter().enumerate() {
                let mesh = &g.meshes[d.mesh];
                pass.draw_indexed(
                    d.section.0..d.section.0 + d.section.1,
                    mesh.vertex_base,
                    i as u32..i as u32 + 1,
                );
            }
        }
        {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("note"),
                color_attachments: &[],
                depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                    view: &depth_view,
                    depth_ops: None,
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&note_pipeline);
            pass.set_bind_group(0, &group0, &[]);
            pass.set_bind_group(1, &group1, &[]);
            pass.set_vertex_buffer(0, vertex_buf.slice(..));
            pass.set_index_buffer(index_buf.slice(..), wgpu::IndexFormat::Uint32);
            for (i, d) in g.draws.iter().enumerate() {
                let mesh = &g.meshes[d.mesh];
                pass.draw_indexed(
                    d.section.0..d.section.0 + d.section.1,
                    mesh.vertex_base,
                    i as u32..i as u32 + 1,
                );
            }
        }
        encoder.copy_buffer_to_buffer(&need_buf, 0, &readback, 0, need_size);
        encoder.copy_buffer_to_buffer(&bits_buf, 0, &readback, need_size, bits_size);
        encoder.copy_buffer_to_buffer(&stats_buf, 0, &readback, need_size + bits_size, 16);
        queue.submit([encoder.finish()]);
        readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data: Vec<u32> = {
            let view = readback.slice(..).get_mapped_range().unwrap();
            view.chunks_exact(4)
                .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };
        readback.unmap();
        let need_words = 2 * ntex.max(1);
        let need = &data[..ntex.max(1)];
        let need_a = &data[ntex.max(1)..need_words];
        let bits = &data[need_words..need_words + SETS * total_words];
        let px = &data[need_words + SETS * total_words..];
        stats_px.push((f64::from(px[0]), f64::from(px[1])));
        // `TILE_DUMP=<file>`: the first frame's needed level of every texture, to compare with
        // another measurement of the same view (the residency attribution test, R-1).
        if f == 0 {
            if let Ok(path) = std::env::var("TILE_DUMP") {
                let mut text = String::from("path,needed_mip,needed_aniso\n");
                for (i, (file, _, _)) in g.textures.iter().enumerate() {
                    let show = |w: u32| if w == u32::MAX { -1 } else { i64::from(w) };
                    text.push_str(&format!(
                        "{},{},{}\n",
                        file.display().to_string().replace(',', ";"),
                        show(need[i]),
                        show(need_a[i])
                    ));
                }
                std::fs::write(path, text).expect("dump written");
            }
        }

        // Whole-level wanted level this frame: `needed - margin`, no coarser than the floor.
        let want: Vec<u8> = (0..ntex)
            .map(|i| {
                if need[i] == u32::MAX {
                    u8::MAX
                } else {
                    (need[i].saturating_sub(1) as usize).min(textures[i].coarse) as u8
                }
            })
            .collect();
        want_hist.push_back(want);
        let want_a: Vec<u8> = (0..ntex)
            .map(|i| {
                if need_a[i] == u32::MAX {
                    u8::MAX
                } else {
                    (need_a[i].saturating_sub(1) as usize).min(textures[i].coarse) as u8
                }
            })
            .collect();
        want_a_hist.push_back(want_a);
        if want_hist.len() > hold {
            want_hist.pop_front();
            want_a_hist.pop_front();
        }

        // Tile touch lists per variant (sparse).
        let word = |set: usize, w: usize| bits[set * total_words + w];
        let mut lists: [Vec<u32>; 4] = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for w in 0..total_words {
            let (fine, main, coarse, aniso) = (
                word(SET_FINE, w),
                word(SET_MAIN, w),
                word(SET_COARSE, w),
                word(SET_ANISO, w),
            );
            let variants = [main | coarse, fine | main | coarse, main, aniso];
            for (v, mut m) in variants.into_iter().enumerate() {
                while m != 0 {
                    let b = m.trailing_zeros();
                    lists[v].push(w as u32 * 32 + b);
                    m &= m - 1;
                }
            }
        }
        for (hi, &h) in hold_values.iter().enumerate() {
            for v in 0..4 {
                held[hi][v].step(f as i64, lists[v].clone(), &tex_of);
            }
            // Whole-level bytes with this hold.
            let window = h.min(want_hist.len());
            let (mut whole_all, mut whole_big) = (0u64, 0u64);
            let (mut whole_a_all, mut whole_a_big) = (0u64, 0u64);
            let mut tile_all = [0u64; 4];
            let mut tile_big = [0u64; 4];
            let mut tilep_all = [0u64; 4];
            let mut tilep_big = [0u64; 4];
            let mut pages_all = [0u64; 4];
            let mut pages_big = [0u64; 4];
            for (i, tex) in textures.iter().enumerate() {
                let mut first = tex.coarse as u8;
                for frame_want in want_hist.iter().rev().take(window) {
                    if frame_want[i] != u8::MAX {
                        first = first.min(frame_want[i]);
                    }
                }
                let mut first_a = tex.coarse as u8;
                for frame_want in want_a_hist.iter().rev().take(window) {
                    if frame_want[i] != u8::MAX {
                        first_a = first_a.min(frame_want[i]);
                    }
                }
                let w = tex.chain[first as usize];
                let wa = tex.chain[first_a as usize];
                whole_all += w;
                whole_a_all += wa;
                let is_big = big(tex);
                if is_big {
                    whole_big += w;
                    whole_a_big += wa;
                }
                for v in 0..4 {
                    let pages = u64::from(held[hi][v].per_tex[i]);
                    let b = tex.tail_bytes() + pages * PAGE_BORDERED;
                    let p = tex.tail_bytes() + pages * PAGE_PAYLOAD;
                    tile_all[v] += b;
                    tilep_all[v] += p;
                    pages_all[v] += pages;
                    if is_big {
                        tile_big[v] += b;
                        tilep_big[v] += p;
                        pages_big[v] += pages;
                    }
                }
            }
            let s = &mut series[hi];
            s.whole_all.push(whole_all as f64);
            s.whole_big.push(whole_big as f64);
            s.whole_a_all.push(whole_a_all as f64);
            s.whole_a_big.push(whole_a_big as f64);
            for v in 0..4 {
                s.tile_all[v].push(tile_all[v] as f64);
                s.tile_big[v].push(tile_big[v] as f64);
                s.tilep_all[v].push(tilep_all[v] as f64);
                s.tilep_big[v].push(tilep_big[v] as f64);
                s.pages_all[v].push(pages_all[v] as f64);
                s.pages_big[v].push(pages_big[v] as f64);
            }
            csv.push_str(&format!(
                "{f},{h},{whole_all},{whole_big},{},{},{},{},{},{},{},{}\n",
                tile_all[0],
                tile_big[0],
                tile_all[1],
                tile_big[1],
                tile_all[2],
                tile_big[2],
                pages_big[0],
                pages_all[0]
            ));
        }
        if f % 100 == 0 {
            eprintln!(
                "TILE frame {f}/{frames} ({:.0}s) visible_px={} textured_px={}",
                run_start.elapsed().as_secs_f32(),
                px[0],
                px[1]
            );
        }
    }

    // ------------------------------------------------------------------ report
    let pixels = f64::from(width) * f64::from(height);
    let visible: Vec<f64> = stats_px.iter().map(|s| s.0 / pixels).collect();
    let textured: Vec<f64> = stats_px
        .iter()
        .map(|s| if s.0 > 0.0 { s.1 / s.0 } else { 0.0 })
        .collect();
    let (vp50, vp5, _) = summary(&visible);
    let (tp50, _, _) = summary(&textured);
    let all_tiles_bytes: u64 = textures
        .iter()
        .map(|t| u64::from(t.tile_total) * PAGE_BORDERED)
        .sum();
    let table_entries: u64 = textures.iter().map(|t| u64::from(t.tile_total)).sum();
    let table_big: u64 = textures
        .iter()
        .filter(|t| big(t))
        .map(|t| u64::from(t.tile_total))
        .sum();
    let edge_waste: f64 = {
        let (mut stored, mut texels) = (0u64, 0u64);
        for t in textures.iter().filter(|t| big(t)) {
            for l in 0..t.coarse {
                stored += u64::from(t.tiles[l].0)
                    * u64::from(t.tiles[l].1)
                    * u64::from(TILE)
                    * u64::from(TILE);
                texels += u64::from(t.levels[l].0) * u64::from(t.levels[l].1);
            }
        }
        if texels == 0 {
            0.0
        } else {
            stored as f64 / texels as f64 - 1.0
        }
    };
    let mut by_class: BTreeMap<u32, (usize, u64)> = BTreeMap::new();
    for t in &textures {
        let e = by_class.entry(t.base_side()).or_default();
        e.0 += 1;
        e.1 += t.chain[0];
    }
    eprintln!("TILE ===== RESULT project={project} level={level} path={path_kind} preset={preset}");
    eprintln!(
        "TILE textures={ntex} native_BC7_MB={:.1} (>=2048: {big_count} textures, {:.1} MB = {:.0}%)",
        mb(bytes_native as f64),
        mb(big_bytes as f64),
        100.0 * big_bytes as f64 / bytes_native.max(1) as f64
    );
    eprintln!(
        "TILE by base side (side: count, MB): {:?}",
        by_class
            .iter()
            .map(|(k, v)| format!("{k}: {}, {:.1}", v.0, mb(v.1 as f64)))
            .collect::<Vec<_>>()
    );
    let covered = visible.iter().filter(|v| **v > 0.5).count();
    eprintln!(
        "TILE visible geometry share of pixels p50={vp50:.3} p95={vp5:.3}; frames with geometry on >50% of pixels: {covered}/{} ; textured share of visible px p50={tp50:.3}; scene centroid {:?}",
        visible.len(),
        g.centroid
    );
    eprintln!(
        "TILE page-table entries total={table_entries} ({:.2} MB at 4 B), >=2048: {table_big} ({:.2} MB); all tiled levels as bordered pages={:.1} MB",
        mb(table_entries as f64 * 4.0),
        mb(table_big as f64 * 4.0),
        mb(all_tiles_bytes as f64)
    );
    eprintln!(
        "TILE edge-tile waste (>=2048, tiled levels, stored page texels over real texels) = {:.1}%; border overhead = {:.1}%",
        100.0 * edge_waste,
        100.0 * (PAGE_BORDERED as f64 / PAGE_PAYLOAD as f64 - 1.0)
    );
    let names = [
        "A trilinear iso (main+coarse)",
        "B trilinear iso + 1 finer (margin 1)",
        "C finest level only",
        "D trilinear aniso 8x (sampler)",
    ];
    for (hi, &h) in hold_values.iter().enumerate() {
        let s = &series[hi];
        let skip = if h > 1 {
            hold.min(s.whole_all.len() / 2)
        } else {
            0
        };
        let cut = |v: &Vec<f64>| v[skip..].to_vec();
        let label = if h == 1 {
            "instant (hold 1 frame)".to_string()
        } else {
            format!("hold {hold_s}s")
        };
        eprintln!("TILE --- {label}, frames {}..{}", skip, s.whole_all.len());
        let rows: [(&str, &Vec<f64>, &Vec<f64>); 2] = [
            ("all", &s.whole_all, &s.whole_all),
            (">=2048", &s.whole_big, &s.whole_big),
        ];
        for (cls, whole, _) in rows {
            let (w50, w95, wmax) = summary(&cut(whole));
            eprintln!(
                "TILE whole[{cls}] MB p50={:.1} p95={:.1} max={:.1}",
                mb(w50),
                mb(w95),
                mb(wmax)
            );
            let whole_a = if cls == "all" {
                &s.whole_a_all
            } else {
                &s.whole_a_big
            };
            let (a50, a95, amax) = summary(&cut(whole_a));
            eprintln!(
                "TILE whole[{cls}] if demand were the aniso sampler footprint: MB p50={:.1} p95={:.1} max={:.1}",
                mb(a50),
                mb(a95),
                mb(amax)
            );
            // The frames at or above the whole path p95, paired frame by frame.
            let whole_cut = cut(whole);
            let mut sorted = whole_cut.clone();
            sorted.sort_by(f64::total_cmp);
            let threshold = percentile(&sorted, 0.95);
            for (v, name) in names.iter().enumerate().take(4) {
                let tile = if cls == "all" {
                    &s.tile_all[v]
                } else {
                    &s.tile_big[v]
                };
                let tilep = if cls == "all" {
                    &s.tilep_all[v]
                } else {
                    &s.tilep_big[v]
                };
                let pages = if cls == "all" {
                    &s.pages_all[v]
                } else {
                    &s.pages_big[v]
                };
                let (t50, t95, tmax) = summary(&cut(tile));
                let (_, p95, _) = summary(&cut(tilep));
                let (g50, g95, _) = summary(&cut(pages));
                let tile_cut = cut(tile);
                let (mut paired, mut paired_n) = (0.0, 0usize);
                for (w, t) in whole_cut.iter().zip(&tile_cut) {
                    if *w >= threshold {
                        paired += 1.0 - t / w;
                        paired_n += 1;
                    }
                }
                let paired = 100.0 * paired / paired_n.max(1) as f64;
                eprintln!(
                    "TILE   tiles[{cls}] {:<34} bordered MB p50={:.1} p95={:.1} max={:.1} | saving p50={:.1}% p95={:.1}% max={:.1}% | payload-only MB p95={:.1} saving p95={:.1}% | paired top-5% frames {:.1}% | pages p50={g50:.0} p95={g95:.0}",
                    name,
                    mb(t50),
                    mb(t95),
                    mb(tmax),
                    100.0 * (1.0 - t50 / w50),
                    100.0 * (1.0 - t95 / w95),
                    100.0 * (1.0 - tmax / wmax),
                    mb(p95),
                    100.0 * (1.0 - p95 / w95),
                    paired,
                );
            }
        }
        // Session union of touched tiles (variant A) over all tiles of the >= 2048 textures.
        let ever: usize = held[hi][0].ever.iter().filter(|b| **b).count();
        let ever_big: usize = textures
            .iter()
            .filter(|t| big(t))
            .map(|t| {
                held[hi][0].ever[t.tbase as usize..(t.tbase + t.tile_total) as usize]
                    .iter()
                    .filter(|b| **b)
                    .count()
            })
            .sum();
        eprintln!(
            "TILE session union of touched tiles (A): {ever} of {table_entries} ({:.1}%); >=2048: {ever_big} of {table_big} ({:.1}%)",
            100.0 * ever as f64 / table_entries.max(1) as f64,
            100.0 * ever_big as f64 / table_big.max(1) as f64
        );
    }
    if selftest {
        // 4096 square on a 1920 x 1080 frame: rho = max(4096/1920, 4096/1080) = 3.79, level 1
        // (2048, 16 x 16 tiles) and level 2 (1024, 8 x 8); the margin level 0 is 32 x 32.
        let last = |v: usize| *series[0].pages_all[v].last().unwrap() as u64;
        eprintln!(
            "TILE selftest pages A={} B={} C={} D={}",
            last(0),
            last(1),
            last(2),
            last(3)
        );
        assert_eq!(last(0), 256 + 64, "A: levels 1 and 2");
        assert_eq!(last(2), 256, "C: level 1");
        assert_eq!(last(1), 1024 + 256 + 64, "B: levels 0, 1, 2");
        assert_eq!(
            last(3),
            256 + 64,
            "D: aniso 1.78 rounds up to 2 taps, level 1 and 2"
        );
        assert!(
            stats_px
                .iter()
                .all(|s| s.0 >= pixels_f(width, height) && s.0 <= pixels_f(width, height) * 1.001)
        );
    }
    if let Ok(out) = std::env::var("TILE_CSV") {
        std::fs::write(out, csv).unwrap();
    }
}
