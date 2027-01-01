//! Where the surfaces of the level are, and how large an object is: what a
//! client needs to stand one thing on another without a picture.
//!
//! The rays are the editor's own (`engine_backend::scene::pick::Surfaces`, which
//! "Drop to floor" and the brushes use). Nothing is changed. The scene is never
//! held while geometry is read from the disk: what is in memory is tested under
//! the lock, and the rest after it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use super::*;
use crate::scene_edit::bounds::{self, Basis, Drawn, Measure};
use engine_backend::scene::lock::{SceneLockExt, WorldReadGuard, WorldWriteGuard};
use engine_backend::scene::pick::{probe_normal, probe_rays, Cast, Surfaces};
use engine_backend::scene::{content, SharedScene, StableId};
use glam::DVec3;
use pulsar_scenedb::Entity;
use tool_registry_macros::tool;

const MAX_POINTS: usize = 256;
const MAX_BOUNDS: usize = 100;
/// How long one call goes on reading geometry from the disk before it answers
/// the points and objects it has not reached as not loaded.
const READ_LIMIT: Duration = Duration::from_secs(20);
/// How many objects that are still loading are named.
const NAMED_LOADING: usize = 10;

/// Find the surface below points of the level (the ground), or along any
/// other direction, and the size of objects. Reads only.
///
/// To stand an object on a surface, ask for its `bounds_of` and for a point
/// above the spot with the object in `ignore_ids`, then raise the object's
/// `y` by `hit.position[1] - bounds.min[1]` with level_editor_set_transform.
/// A child's `position` is relative to its parent, so this is right only
/// under parents that are neither rotated nor scaled.
///
/// Each point is answered with the first surface from it: `position`,
/// `normal` (towards the ray's start), `distance`, the `object` and what the
/// answer is based on: `drawn` (what is drawn, not colliders) or
/// `reported_ground` (ground a component reports without an object or a
/// normal; negative `distance`: the point is under it). Reported ground
/// answers only rays straight down and takes no notice of `ignore_ids`.
/// `hit: null` means no surface was met. `not_loaded: true` means geometry had
/// to be read and the call ran out of time, so ask again, for less.
/// `still_loading` lists objects whose geometry has not arrived, which no
/// answer can include. Hidden objects are not hit.
///
/// Bounds are of the object and everything under it, in the world, with their
/// own `basis`: `triangles` (tight; posed skinned shapes beside fixed ones on
/// one object are not counted), `boxes` (some part is measured by its
/// selection box, which may be larger than it looks) or `position` (nothing
/// is drawn).
///
/// # Arguments
/// * `points` - Where the rays start, `[[x, y, z], ...]` in metres, at most
///   256.
/// * `direction` - Which way every ray goes. Default `[0, -1, 0]`, down.
/// * `bounds_of` - Ids of objects to measure, at most 100.
/// * `ignore_ids` - Objects the rays pass through, each with everything under
///   it: the object being placed.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_find_surface(
    ctx: &ToolContext,
    points: Option<Vec<[f64; 3]>>,
    direction: Option<[f64; 3]>,
    bounds_of: Option<Vec<String>>,
    ignore_ids: Option<Vec<String>>,
) -> Result<Value> {
    let points: Vec<DVec3> = points
        .unwrap_or_default()
        .into_iter()
        .map(DVec3::from_array)
        .collect();
    let bounds_of = bounds_of.unwrap_or_default();
    if points.is_empty() && bounds_of.is_empty() {
        bail!("Pass `points` to find surfaces, `bounds_of` to measure objects, or both");
    }
    if points.len() > MAX_POINTS || bounds_of.len() > MAX_BOUNDS {
        bail!("At most {MAX_POINTS} points and {MAX_BOUNDS} objects in one call; split it");
    }
    if !points.iter().all(|point| point.is_finite()) {
        bail!("The points must be finite numbers");
    }
    let direction = direction.map_or(DVec3::NEG_Y, DVec3::from_array);
    let Some(direction) = direction.try_normalize().filter(|d| d.is_finite()) else {
        bail!("`direction` must be a vector of some length");
    };
    let state = open_scene(ctx)?;
    let (scene, level_loading) = {
        let state = state.read();
        (state.scene.shared_scene(), state.scene.is_loading())
    };

    let mut taken = take(
        &scene,
        &points,
        direction,
        &bounds_of,
        ignore_ids.unwrap_or_default(),
    )?;
    let reported = reported_ground(&scene, &mut taken, &points, direction);
    // From here the scene is free.
    let deadline = Instant::now() + READ_LIMIT;
    let probes = probe_rays(direction);
    let mut found = Vec::with_capacity(points.len());
    for ((point, casts), reported) in points.iter().zip(taken.casts).zip(reported) {
        found.push(answer(*point, &probes, casts, reported, deadline));
    }

    let mut result = serde_json::Map::new();
    if !found.is_empty() {
        let world = WorldReadGuard(scene.read_traced());
        let points: Vec<Value> = found.iter().map(|found| found.json(&world)).collect();
        result.insert("direction".into(), json!(direction.to_array()));
        result.insert("points".into(), points.into());
    }
    if !bounds_of.is_empty() {
        let measured: Vec<Value> = bounds_of
            .iter()
            .zip(taken.measures)
            .map(|(id, (measure, loading))| bounds_json(id, &measure, loading, deadline))
            .collect();
        result.insert("bounds".into(), measured.into());
    }
    if !taken.still_loading.is_empty() {
        let ids: Vec<&String> = taken.still_loading.iter().take(NAMED_LOADING).collect();
        result.insert(
            "still_loading".into(),
            json!({ "count": taken.still_loading.len(), "ids": ids }),
        );
    }
    if level_loading {
        result.insert("level_loading".into(), true.into());
    }
    Ok(result.into())
}

/// What a call takes from the world while it holds it.
struct Taken {
    surfaces: Surfaces,
    /// For each point, its ray and the four beside it that measure the side.
    casts: Vec<[Cast; 5]>,
    reports_ground: bool,
    /// For each object to measure, and whether it is still loading.
    measures: Vec<(Measure, bool)>,
    still_loading: Vec<String>,
}

fn take(
    scene: &SharedScene,
    points: &[DVec3],
    direction: DVec3,
    bounds_of: &[String],
    ignore_ids: Vec<String>,
) -> Result<Taken> {
    let world = WorldReadGuard(scene.read_traced());
    let entity = |id: &String| {
        world.entity_for(id).ok_or_else(|| {
            anyhow!("No object with id '{id}'. Use level_editor_list_objects to find ids.")
        })
    };
    let mut ignored: HashSet<Entity> = HashSet::new();
    for id in &ignore_ids {
        let root = entity(id)?;
        ignored.insert(root);
        ignored.extend(world.descendants_of(Some(root)));
    }
    let measured = bounds_of.iter().map(entity).collect::<Result<Vec<_>>>()?;
    let measures = bounds::measure(&world, &measured)
        .into_iter()
        .zip(&measured)
        .map(|(measure, &object)| (measure, content::is_arriving(&world, object)))
        .collect();

    let mut surfaces = Surfaces::collect(&world, &|object| ignored.contains(&object));
    let mut still_loading = Vec::new();
    let mut casts = Vec::with_capacity(points.len());
    let mut reports_ground = false;
    if !points.is_empty() {
        let probes = probe_rays(direction);
        casts.extend(
            points
                .iter()
                .map(|&point| probes.map(|probe| surfaces.begin_cast(&world, point, probe))),
        );
        reports_ground = surfaces.reports_ground(&world);
        still_loading = world
            .query::<&StableId>()
            .filter(|&(object, _)| {
                !ignored.contains(&object)
                    && world.is_shown(object)
                    && content::is_loading(&world, object)
            })
            .map(|(_, id)| id.0.clone())
            .collect();
        still_loading.sort();
    }
    Ok(Taken {
        surfaces,
        casts,
        reports_ground,
        measures,
        still_loading,
    })
}

/// For each point, how far below it the ground a component reports is. Only for
/// rays straight down, which is what such ground answers, and only with the
/// scene held for writing when a component reports at all.
fn reported_ground(
    scene: &SharedScene,
    taken: &mut Taken,
    points: &[DVec3],
    direction: DVec3,
) -> Vec<Option<f64>> {
    if !taken.reports_ground || direction.dot(DVec3::NEG_Y) < 1.0 - 1e-9 {
        return vec![None; points.len()];
    }
    let mut world = WorldWriteGuard(scene.write_traced());
    points
        .iter()
        .map(|&point| taken.surfaces.reported_below(&mut world, point))
        .collect()
}

/// The answer to one point.
struct Found {
    from: DVec3,
    hit: Hit,
}

enum Hit {
    Nothing,
    NotLoaded,
    Drawn {
        distance: f64,
        position: DVec3,
        normal: DVec3,
        object: Entity,
    },
    Reported {
        distance: f64,
        position: DVec3,
    },
}

fn answer(
    from: DVec3,
    probes: &[DVec3; 5],
    casts: [Cast; 5],
    reported: Option<f64>,
    deadline: Instant,
) -> Found {
    if casts.iter().any(Cast::may_wait) && Instant::now() >= deadline {
        return Found {
            from,
            hit: Hit::NotLoaded,
        };
    }
    let mut casts = casts.map(Some);
    let drawn = casts[0].take().and_then(Cast::resolve);
    // As "Drop to floor" has it: the higher of the two is the ground.
    let reported = reported.filter(|&below| drawn.is_none_or(|(drawn, _)| below < drawn - 0.01));
    let hit = match (reported, drawn) {
        (Some(distance), _) => Hit::Reported {
            distance,
            position: from + probes[0] * distance,
        },
        (None, Some((distance, object))) => Hit::Drawn {
            distance,
            position: from + probes[0] * distance,
            normal: probe_normal(from, probes, distance, |probe| {
                let (reach, _) = casts[probe].take()?.resolve()?;
                Some(reach)
            }),
            object,
        },
        (None, None) => Hit::Nothing,
    };
    Found { from, hit }
}

impl Found {
    fn json(&self, world: &World) -> Value {
        let from = self.from.to_array();
        match self.hit {
            Hit::Nothing => json!({ "from": from, "hit": null }),
            Hit::NotLoaded => json!({ "from": from, "hit": null, "not_loaded": true }),
            Hit::Drawn {
                distance,
                position,
                normal,
                object,
            } => {
                // Gone since the ray was cast: the surface was there.
                let object = world.get::<StableId>(object).map(|id| {
                    let name = scene_edit::objects::get_object(world, &id.0).map(|o| o.name);
                    json!({ "id": id.0, "name": name })
                });
                json!({ "from": from, "hit": {
                    "position": position.to_array(),
                    "normal": normal.to_array(),
                    "distance": distance,
                    "object": object,
                    "basis": "drawn",
                }})
            }
            Hit::Reported { distance, position } => json!({ "from": from, "hit": {
                "position": position.to_array(),
                "normal": null,
                "distance": distance,
                "object": null,
                "basis": "reported_ground",
            }}),
        }
    }
}

fn bounds_json(id: &str, measure: &Measure, loading: bool, deadline: Instant) -> Value {
    let mut answer = match measure.drawn(deadline) {
        Drawn::Measured(bounds, basis) => json!({
            "id": id,
            "min": bounds.min.to_array(),
            "max": bounds.max.to_array(),
            "size": (bounds.max - bounds.min).to_array(),
            "center": bounds.center().to_array(),
            "basis": match basis {
                Basis::Triangles => "triangles",
                Basis::Boxes => "boxes",
                Basis::Position => "position",
            },
        }),
        Drawn::Nowhere => json!({ "id": id, "min": null, "max": null }),
        Drawn::OutOfTime => json!({ "id": id, "min": null, "max": null, "not_loaded": true }),
    };
    if loading {
        answer["still_loading"] = true.into();
    }
    answer
}

#[cfg(test)]
#[path = "surface_tests.rs"]
mod tests;
