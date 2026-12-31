//! What a portal shows, against the same content standing where the portal
//! shows it: its picture, its depth, its motion, what the opening cuts off and
//! what stands in front of it.
//!
//! The near opening is at the origin and faces the camera, so its frame is the
//! world's: content at `far + turned(p)` shows at `p`. Placing the same mesh at
//! `p` with no portal is the reference.

use super::*;

/// The far portals stand kilometres away, so only the opening shows their side.
pub(super) const FAR: f32 = 5000.0;
const DEEPER: f32 = 9000.0;

/// An object placed for a frame.
#[derive(Clone, Copy)]
pub(super) struct Place {
    pub at: [f32; 3],
    pub turn: f32,
    pub scale: [f32; 3],
}

impl Place {
    /// The place beside a far portal at `x`, turned `turn` degrees, that the
    /// opening shows as `self`.
    fn beside(self, x: f32, turn: f32) -> Self {
        let at = glam::Quat::from_rotation_y(turn.to_radians()) * glam::Vec3::from(self.at);
        Self {
            at: [at.x + x, at.y, at.z],
            turn: self.turn + turn,
            ..self
        }
    }

    pub fn set(self, state: &mut LevelEditorState, id: &str) {
        execute_command(
            state,
            SceneCommand::SetTransform {
                id: id.to_string(),
                position: Some(self.at.map(f64::from)),
                rotation: Some([0.0, self.turn, 0.0]),
                scale: Some(self.scale),
            },
        );
    }

    fn drop(self, state: &mut LevelEditorState) -> String {
        let id = drop_mesh(state);
        self.set(state, &id);
        id
    }
}

pub(super) struct Stage {
    pub harness: Harness,
    pub radius: f32,
}

impl Stage {
    pub fn new() -> Option<Self> {
        let Some((device, queue)) = device() else {
            eprintln!("skipping: no GPU adapter available");
            return None;
        };
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(env!("CARGO_MANIFEST_DIR").to_string());
        let radius = typed_mesh().bounds_local[3];
        Some(Self {
            harness: Harness::new(device, queue, radius),
            radius,
        })
    }

    /// The near portal and its partner, turned `turn` degrees.
    pub fn linked(&self, turn: f32) -> LevelEditorState {
        let mut state = LevelEditorState::new();
        let near = add_portal(&mut state, self.radius, "near", [0.0; 3], 5);
        rotate_y(&mut state, &near, 180.0);
        let far = add_portal(&mut state, self.radius, "far", [FAR, 0.0, 0.0], 5);
        rotate_y(&mut state, &far, turn);
        state
    }

    fn still(&self, state: &LevelEditorState) -> Frame {
        self.harness
            .still_frames(&mut self.harness.renderer(state), 8)
    }

    /// Where the near opening is in a picture `side` texels wide: whether each
    /// texel is inside it by `margin` texels (outside it for a negative one).
    pub fn opening(&self, side: u32, margin: f32) -> Vec<bool> {
        let half = f64::from(self.radius) * 1.5;
        let mut renderer = HelioRenderer::new(LevelEditorState::new().scene.shared_scene());
        renderer.set_editor_camera_state(self.harness.camera);
        let corners = [(-1.0, 1.0), (1.0, 1.0), (1.0, -1.0), (-1.0, -1.0)].map(|(x, y)| {
            let at = renderer
                .project_world_point(glam::DVec3::new(x * half, y * half, 0.0))
                .expect("the opening is in front of the camera");
            glam::Vec2::from(at) * side as f32
        });
        (0..side * side)
            .map(|i| {
                let p = glam::vec2((i % side) as f32 + 0.5, (i / side) as f32 + 0.5);
                (0..4).all(|k| {
                    let (a, b) = (corners[k], corners[(k + 1) % 4]);
                    // Clockwise on a screen whose y points down.
                    (b - a).normalize().perp_dot(p - a) >= margin
                })
            })
            .collect()
    }
}

fn differs(a: &[u8], b: &[u8]) -> bool {
    (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum::<u32>() > PIXEL_THRESHOLD
}

/// The texels of `region` whose depth differs, and its pixels whose colour does.
pub(super) fn differences(a: &Frame, b: &Frame, depth: &[bool], color: &[bool]) -> Difference {
    Difference {
        color_pixels: a
            .color
            .chunks_exact(4)
            .zip(b.color.chunks_exact(4))
            .zip(color)
            .filter(|((a, b), inside)| **inside && differs(a, b))
            .count(),
        depth_texels: a
            .depth
            .iter()
            .zip(&b.depth)
            .zip(depth)
            .filter(|((a, b), inside)| **inside && depth_differs(**a, **b))
            .count(),
    }
}

fn count(region: &[bool]) -> usize {
    region.iter().filter(|inside| **inside).count()
}

/// The share of a region that may differ between a portal's view and its
/// reference: the edges of a mesh, whose f32 matrices come from other numbers.
const EDGES: f32 = 0.01;

/// A linked portal shows its far side as if it stood behind the opening: at the
/// same pixels, depth and colour as the same mesh placed there, with the far
/// portal straight and turned, with a mirrored mesh, and through a second
/// portal behind the first.
#[test]
fn a_portal_view_is_the_picture_of_its_content_standing_there() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    // Off the middle and turned, so that a swapped or mirrored axis shows.
    let place = Place {
        at: [0.4 * r, 0.2 * r, -2.0 * r],
        turn: 25.0,
        scale: [0.6, 0.9, 0.5],
    };
    let mirrored = Place {
        scale: [-0.6, 0.9, 0.5],
        ..place
    };
    let reference = |place: Place| {
        let mut state = LevelEditorState::new();
        place.drop(&mut state);
        stage.still(&state)
    };
    let behind = |place: Place, turn: f32| {
        let mut state = stage.linked(turn);
        place.beside(FAR, turn).drop(&mut state);
        stage.still(&state)
    };
    // A second pair behind the first: its near opening shows at `step`, and the
    // mesh beyond its far one as far behind that as `place` is.
    let step = glam::vec3(0.0, 0.0, -0.5 * r);
    let nested = |place: Place| {
        let mut state = stage.linked(0.0);
        let inner = add_portal(&mut state, r, "inner", [FAR, 0.0, step.z], 6);
        rotate_y(&mut state, &inner, 180.0);
        add_portal(&mut state, r, "deeper", [DEEPER, 0.0, 0.0], 6);
        Place {
            at: (glam::Vec3::from(place.at) - step).into(),
            ..place
        }
        .beside(DEEPER, 0.0)
        .drop(&mut state);
        stage.still(&state)
    };
    let (direct, direct_mirrored) = (reference(place), reference(mirrored));
    let empty = stage
        .harness
        .frames(&mut stage.harness.renderer(&LevelEditorState::new()), || {});
    for (label, seen, reference) in [
        ("straight", behind(place, 0.0), &direct),
        ("turned", behind(place, 90.0), &direct),
        ("mirrored", behind(mirrored, 0.0), &direct_mirrored),
        ("nested", nested(place), &direct),
    ] {
        seen.dump(&format!("portal_view_{label}"));
        reference.dump(&format!("portal_view_{label}_reference"));
        let depth = stage.opening(seen.depth_width, 2.0);
        let color = stage.opening(SIZE, 2.0);
        let shown = differences(reference, &empty, &depth, &color);
        let off = differences(&seen, reference, &depth, &color);
        println!("PORTAL VIEW {label}: {off:?} of {shown:?}");
        assert!(
            shown.depth_texels > 100 && shown.color_pixels > 100,
            "{label}: the reference shows nothing in the opening: {shown:?}"
        );
        assert!(
            off.depth_texels as f32 <= shown.depth_texels as f32 * EDGES
                && off.color_pixels as f32 <= shown.color_pixels as f32 * EDGES,
            "{label}: the portal's view is not the picture of its content: {off:?} of {shown:?}"
        );
    }
}

/// Nothing of the far side is drawn outside the opening or in front of it, and
/// the opening is filled to its edges, by a mesh far larger than the opening
/// and by one that stands in the far portal's plane.
#[test]
fn a_portal_shows_nothing_outside_its_opening() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    let empty = stage
        .harness
        .frames(&mut stage.harness.renderer(&stage.linked(0.0)), || {});
    let side = empty.depth_width;
    let (inside, around) = (stage.opening(side, 1.5), stage.opening(side, -1.5));
    // The picture is drawn at the depth's size and enlarged, so an edge there is
    // as many pixels wide.
    let around_color = stage.opening(SIZE, -1.5 * SIZE as f32 / side as f32);
    let render = |place: Place| {
        let mut state = stage.linked(0.0);
        place.beside(FAR, 0.0).drop(&mut state);
        stage.still(&state)
    };
    let wall = render(Place {
        at: [0.0, 0.0, -2.0 * r],
        turn: 0.0,
        scale: [20.0, 20.0, 0.1],
    });
    wall.dump("portal_opening_wall");
    // Bright content glows past the edge, so a pixel there shows the far side
    // when it is nearer the wall's colour than what is there without it.
    let away = |a: &[u8], b: &[u8]| (0..3).map(|i| u32::from(a[i].abs_diff(b[i]))).sum::<u32>();
    let lit = {
        let at = (4 * (SIZE / 3 * SIZE + SIZE / 4)) as usize;
        wall.color[at..at + 4].to_vec()
    };
    let outside = |frame: &Frame| {
        let texels = (frame.depth.iter().zip(&empty.depth).zip(&around))
            .filter(|((a, b), around)| !**around && depth_differs(**a, **b))
            .count();
        let pixels = (frame.color.chunks_exact(4))
            .zip(empty.color.chunks_exact(4))
            .zip(&around_color)
            .filter(|((a, b), around)| !**around && away(a, &lit) < away(a, b))
            .count();
        (texels, pixels)
    };
    let filled = differences(&wall, &empty, &inside, &around_color).depth_texels;
    println!(
        "PORTAL OPENING wall: {filled} of {} texels in {side} across, outside {:?}",
        count(&inside),
        outside(&wall)
    );
    assert_eq!(filled, count(&inside), "the wall does not fill the opening");
    assert_eq!(outside(&wall), (0, 0), "the wall shows outside the opening");

    // Half of this one is on the camera's side of the far portal.
    let astride = render(Place {
        at: [0.0; 3],
        turn: 45.0,
        scale: [0.5; 3],
    });
    astride.dump("portal_opening_astride");
    assert_eq!(outside(&astride), (0, 0));
    let shown = differences(&astride, &empty, &inside, &around_color).depth_texels;
    assert!(shown > 0, "the half beyond the plane does not show");
    // Reversed depth: nearer is larger. The opening's plane is nearest at the
    // point under the camera, so nothing shown lies nearer than that.
    let camera = stage.harness.camera;
    let (sin, cos) = (-f64::from(camera.pitch)).sin_cos();
    let nearest = |frame: &Frame| {
        frame
            .depth
            .iter()
            .zip(&inside)
            .filter(|(_, inside)| **inside)
            .map(|(depth, _)| *depth)
            .fold(0.0f32, f32::max)
    };
    // The lowest corner of the opening's plane along the view's axis.
    let half = 1.5 * f64::from(r);
    let plane = [half, -half].map(|y| camera.position[2] * cos + (camera.position[1] - y) * sin);
    let limit = plane[0].min(plane[1]);
    let reference = {
        let mut state = LevelEditorState::new();
        Place {
            at: [0.0, 0.0, camera.position[2] as f32 - limit as f32],
            turn: 0.0,
            scale: [20.0, 20.0, 0.001],
        }
        .drop(&mut state);
        stage.still(&state)
    };
    assert!(
        nearest(&astride) <= nearest(&reference) * 1.05,
        "the half in front of the far portal shows: {} against {}",
        nearest(&astride),
        nearest(&reference)
    );
}

/// Depth order at an opening: a mesh in front of it covers it and what it
/// shows, and a mesh behind it in the camera's own world is not seen through it.
#[test]
fn a_mesh_in_front_covers_a_portal_and_one_behind_it_is_hidden() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    let content = Place {
        at: [0.0, 0.0, -2.0 * r],
        turn: 0.0,
        scale: [20.0, 20.0, 0.1],
    };
    let front = Place {
        at: [0.5 * r, 0.0, 0.8 * r],
        turn: 30.0,
        scale: [0.4; 3],
    };
    // Nearer than the content, so that it would win by depth.
    let back = Place {
        at: [-0.5 * r, 0.0, -1.0 * r],
        turn: 0.0,
        scale: [0.5; 3],
    };
    let render = |own: &[Place]| {
        let mut state = stage.linked(0.0);
        content.beside(FAR, 0.0).drop(&mut state);
        for place in own {
            place.drop(&mut state);
        }
        stage.still(&state)
    };
    let direct = |place: Place| {
        let mut state = LevelEditorState::new();
        place.drop(&mut state);
        stage.still(&state)
    };
    let empty = stage
        .harness
        .frames(&mut stage.harness.renderer(&LevelEditorState::new()), || {});
    let plain = render(&[]);
    let covered = render(&[front, back]);
    covered.dump("portal_order");
    let (front, back) = (direct(front), direct(back));

    let inside = stage.opening(covered.depth_width, 2.0);
    let covers = |frame: &Frame| -> Vec<bool> {
        frame
            .depth
            .iter()
            .zip(&empty.depth)
            .zip(&inside)
            .map(|((a, b), inside)| *inside && depth_differs(*a, *b))
            .collect()
    };
    let (by_front, by_back) = (covers(&front), covers(&back));
    assert!(count(&by_front) > 100 && count(&by_back) > 100);
    let rest: Vec<bool> = inside
        .iter()
        .zip(&by_front)
        .map(|(inside, front)| *inside && !front)
        .collect();
    let none = vec![false; (SIZE * SIZE) as usize];
    let wrong_front = differences(&covered, &front, &by_front, &none).depth_texels;
    let wrong_rest = differences(&covered, &plain, &rest, &none).depth_texels;
    println!(
        "PORTAL ORDER: {wrong_front} of {} in front, {wrong_rest} of {} beside it",
        count(&by_front),
        count(&rest)
    );
    assert!(
        wrong_front as f32 <= count(&by_front) as f32 * EDGES,
        "the opening shows over the mesh in front of it: {wrong_front} texels"
    );
    assert!(
        wrong_rest as f32 <= count(&rest) as f32 * EDGES,
        "the mesh behind the opening shows in it: {wrong_rest} texels"
    );
}

/// What moves beyond a portal has the motion on screen it would have standing
/// behind the opening, through a straight and a turned pair: a still mesh, a
/// mesh that moves by itself, and one the camera moves away from.
#[test]
fn portal_content_has_the_motion_of_its_content_standing_there() {
    let Some(stage) = Stage::new() else { return };
    let r = stage.radius;
    let harness = &stage.harness;
    let view = harness.texture.create_view(&Default::default());
    let start = Place {
        at: [0.0, 0.0, -2.0 * r],
        turn: 25.0,
        scale: [0.6; 3],
    };
    // Sideways, up and away: every axis of a turned map shows.
    let step = glam::vec3(0.05, 0.02, -0.04) * r;
    // The motion of each texel in the last of a few frames in which the mesh
    // takes `mesh` steps and the camera `camera` ones.
    let motion = |turn: Option<f32>, mesh: f32, camera: f64| {
        let mut state = turn.map_or_else(LevelEditorState::new, |turn| stage.linked(turn));
        let place = |i: usize| {
            let at = glam::Vec3::from(start.at) + step * mesh * i as f32;
            let place = Place {
                at: at.into(),
                ..start
            };
            turn.map_or(place, |turn| place.beside(FAR, turn))
        };
        let id = place(0).drop(&mut state);
        let mut renderer = harness.renderer(&state);
        harness.still_frames(&mut renderer, 8);
        for i in 1..=4 {
            if mesh != 0.0 {
                place(i).set(&mut state, &id);
            }
            let mut eye = harness.camera;
            eye.position[0] += camera * i as f64;
            renderer.set_editor_camera_state(eye);
            renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
            let drawn = renderer
                .render_frame(&harness.device, &harness.queue, &view, SIZE, SIZE, FORMAT)
                .is_some();
            assert!(drawn, "no frame was encoded");
            harness
                .device
                .poll(wgpu::PollType::wait_indefinitely())
                .unwrap();
        }
        motion_texels(harness, &renderer)
    };
    for (label, turn, mesh, camera) in [
        ("still", 90.0, 0.0, 0.0),
        ("mesh", 0.0, 1.0, 0.0),
        // Against each other, so their motions add up.
        ("both", 90.0, 1.0, -0.05 * f64::from(r)),
    ] {
        let direct = motion(None, mesh, camera);
        let through = motion(Some(turn), mesh, camera);
        let side = through.len().isqrt() as u32;
        // Texels both draw, inside the opening wherever the camera went.
        let both: Vec<_> = through
            .iter()
            .zip(&direct)
            .zip(stage.opening(side, side as f32 / 16.0))
            .filter(|((a, b), inside)| *inside && a[3] >= 2.0 && b[3] >= 2.0)
            .map(|((a, b), _)| {
                let (a, b) = (glam::vec2(a[0], a[1]), glam::vec2(b[0], b[1]));
                ((a - b).length(), b.length())
            })
            .collect();
        // Texels at the mesh's edges hold another face in one of the two.
        let off = both.iter().filter(|(off, _)| *off > 0.05).count();
        let most = both.iter().map(|(_, length)| *length).fold(0.0, f32::max);
        println!(
            "PORTAL MOTION {label}, turned {turn}: {off} of {} texels off, moving {most} pixels",
            both.len()
        );
        assert!(both.len() > 100, "{label}, {turn}: the mesh does not show");
        assert_eq!(
            most > 1.0,
            label != "still",
            "{label}: the reference moves {most}"
        );
        assert!(
            off as f32 <= both.len() as f32 * EDGES,
            "{label}, turned {turn}: {off} of {} texels move another way",
            both.len()
        );
    }
}
