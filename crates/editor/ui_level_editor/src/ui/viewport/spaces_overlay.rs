//! The "Coordinate Spaces" overlay: the axes and the origin of every space of
//! the level (rigid frames, placed sublevels), with the name each has on every
//! machine and its number in the renderer. Of the selected object it shows its
//! own axes, the level's axes beside them, and the way to the origin of the
//! space it is in.

use engine_backend::scene::debug_tables::{frame_views, key_text, FrameView};
use engine_backend::scene::{frames, SceneWorldExt as _};
use engine_backend::subsystems::render::helio_renderer::{
    OverlayDepth, OverlayLabel, OverlayLine, ToolOverlay,
};
use glam::DVec3;
use gpui::prelude::*;
use gpui::*;
use pulsar_scenedb::World;
use ui::{v_flex, ActiveTheme as _};

use crate::extend::viewport::{DebugOverlay, OverlayContext};

/// Its id among the debug overlays.
const ID: &str = "coordinate_spaces";
/// The length of an axis, by its distance from the camera: as long on the screen
/// near and far.
const LENGTH: f64 = 0.12;
/// Of X, Y and Z, as the move tool has them.
const COLORS: [[f32; 4]; 3] = [
    [0.95, 0.26, 0.21, 1.0],
    [0.30, 0.80, 0.31, 1.0],
    [0.25, 0.50, 1.0, 1.0],
];
const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Of the level's axes at the selected object.
const FAINT: f32 = 0.45;

pulsar_plugins::inventory::submit! {
    DebugOverlay {
        origin: pulsar_plugins::engine_origin!(),
        id: ID,
        menu_label: "Coordinate Spaces",
        debug_mode: None,
        panel,
        // Its lines and labels go with the tool's (`add_to`).
        perspective: |_| {},
        hidden: |_| {},
    }
}

/// Whether it is one of the overlays that are `shown`.
pub(super) fn is_among(shown: &[&'static str]) -> bool {
    shown.contains(&ID)
}

/// Draw the spaces of `world` into `overlay`, seen from `eye`.
pub(super) fn add_to(overlay: &mut ToolOverlay, world: &World, selected: Option<&str>, eye: DVec3) {
    let mut axes = |origin: DVec3, axes: [DVec3; 3], alpha: f32, width: f32| {
        let length = origin.distance(eye) * LENGTH;
        for (axis, [r, g, b, _]) in axes.into_iter().zip(COLORS) {
            overlay.lines.push(OverlayLine {
                from: origin.to_array(),
                to: (origin + axis * length).to_array(),
                color: [r, g, b, alpha],
                width,
                depth: OverlayDepth::OnTop,
            });
        }
    };
    let level = [DVec3::X, DVec3::Y, DVec3::Z];
    axes(DVec3::ZERO, level, 1.0, 2.0);
    let views = frame_views(world);
    for view in &views {
        axes(view.origin, view.axes, 1.0, 2.0);
    }
    let object = selected.and_then(|id| world.entity_for(id));
    let at = object.and_then(|object| frames::world_pose_of(world, object));
    if let (Some(object), Some(at)) = (object, at) {
        let turn = at.pose.rotation;
        axes(at.pose.position, level.map(|axis| turn * axis), 1.0, 3.0);
        axes(at.pose.position, level, FAINT, 1.0);
        overlay.lines.push(OverlayLine {
            from: origin_around(world, object, &views).to_array(),
            to: at.pose.position.to_array(),
            color: WHITE,
            width: 1.0,
            depth: OverlayDepth::OnTop,
        });
    }
    overlay.labels.push(label(DVec3::ZERO, "Level".into()));
    for view in &views {
        let text = match view.space {
            Some(space) => format!("{} ({space})", view.name),
            None => view.name.clone(),
        };
        overlay.labels.push(label(view.origin, text));
    }
}

/// The origin of the space `object` is in.
fn origin_around(world: &World, object: pulsar_scenedb::Entity, views: &[FrameView]) -> DVec3 {
    let around = frames::frame_above(world, object);
    let view = views.iter().find(|view| Some(view.owner) == around);
    view.map_or(DVec3::ZERO, |view| view.origin)
}

fn label(at: DVec3, text: String) -> OverlayLabel {
    OverlayLabel {
        position: at.to_array(),
        text,
        color: WHITE,
    }
}

/// What the panel says of the selected object.
fn selected_lines(world: &World, id: &str, views: &[FrameView]) -> Vec<String> {
    let Some(object) = world.entity_for(id) else {
        return Vec::new();
    };
    let around = frames::frame_above(world, object);
    let within = views.iter().find(|view| Some(view.owner) == around);
    let mut lines = vec![match within {
        Some(view) => format!("Selected: in {} (space {})", view.name, space_text(view)),
        None => "Selected: in the level (space 0)".into(),
    }];
    if let Some(there) = frames::pose_in_frame(world, object) {
        lines.push(format!("In its frame: {}", metres(there.pose.position)));
    }
    if let Some(there) = frames::world_pose_of(world, object) {
        lines.push(format!("In the level: {}", metres(there.pose.position)));
    }
    lines
}

fn metres(at: DVec3) -> String {
    format!("{:.3}, {:.3}, {:.3}", at.x, at.y, at.z)
}

fn panel(context: &OverlayContext, cx: &mut App) -> AnyElement {
    let (views, selected) = {
        let state = context.state.read();
        let selected = state.scene.selected_object();
        let world = state.scene.world();
        let views = frame_views(&world);
        let selected = selected.map(|id| selected_lines(&world, &id, &views));
        (views, selected.unwrap_or_default())
    };
    let theme = cx.theme();
    let (foreground, muted) = (theme.foreground, theme.muted_foreground);
    let quiet = move |text: String| div().text_xs().text_color(muted).child(text);
    let spaces = views.iter().map(|view| {
        let key = view.key.map_or_else(|| "none".into(), key_text);
        v_flex()
            .child(div().text_xs().text_color(foreground).child(format!(
                "{} (space {})",
                view.name,
                space_text(view)
            )))
            .child(quiet(format!("Origin: {}", metres(view.origin))))
            .child(quiet(format!("Inside space {}, key {key}", view.within)))
    });
    v_flex()
        .gap_2()
        .p_3()
        .bg(theme.background.opacity(0.85))
        .rounded_lg()
        .border_1()
        .border_color(theme.border.opacity(0.5))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(foreground)
                .child("Coordinate Spaces"),
        )
        .when(!selected.is_empty(), |card| {
            card.child(v_flex().children(selected.into_iter().map(quiet)))
        })
        .when(views.is_empty(), |card| {
            card.child(quiet(
                "Everything here is in the level itself. A rigid frame or a placed sublevel adds a space.".into(),
            ))
        })
        .children(spaces)
        .into_any_element()
}

fn space_text(view: &FrameView) -> String {
    view.space
        .map_or_else(|| "none".into(), |it| it.to_string())
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::frames::{make_frame, sync_spaces};
    use engine_backend::scene::{SpawnObject, TransformValue};

    use super::{add_to, frame_views, selected_lines, DVec3, ToolOverlay, World, LENGTH};
    use engine_backend::scene::SceneWorldExt as _;

    #[test]
    fn the_overlay_draws_every_space_and_the_way_to_the_selected_object() {
        let mut world = World::new();
        let object = |at| {
            SpawnObject::new("Ship").with_transform(TransformValue {
                position: at,
                ..TransformValue::default()
            })
        };
        let ship = world.spawn_object(object([10.0, 0.0, 0.0])).unwrap();
        make_frame(&mut world, ship).unwrap();
        sync_spaces(&mut world);
        let crate_ = world.spawn_object(object([0.0, 3.0, 0.0]).with_parent(Some(ship)));
        let crate_ = crate_.unwrap();
        let id = world.stable_id_of(crate_).unwrap().to_owned();

        let mut overlay = ToolOverlay::default();
        add_to(&mut overlay, &world, None, DVec3::new(0.0, 0.0, 100.0));
        assert_eq!(overlay.lines.len(), 6, "the level's axes and the ship's");
        let texts: Vec<_> = overlay.labels.iter().map(|it| it.text.as_str()).collect();
        assert_eq!(texts, ["Level", "Ship (1)"]);
        assert!((overlay.lines[0].to[0] - 100.0 * LENGTH).abs() < 1e-9);

        let mut overlay = ToolOverlay::default();
        add_to(&mut overlay, &world, Some(&id), DVec3::Z);
        let way = overlay.lines.last().unwrap();
        assert_eq!((way.from, way.to), ([10.0, 0.0, 0.0], [10.0, 3.0, 0.0]));
        let lines = selected_lines(&world, &id, &frame_views(&world));
        assert_eq!(
            lines,
            [
                "Selected: in Ship (space 1)",
                "In its frame: 0.000, 3.000, 0.000",
                "In the level: 10.000, 3.000, 0.000",
            ]
        );
    }
}
