//! The "Server Zones" overlay: the part of the level and of its moving frames
//! that each zone of a server world has, from the map in `zones.json` at the
//! root of the project. A worker reads it when the overlay is turned on, after
//! each save of the level and when asked to.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use engine_backend::subsystems::render::helio_renderer::{
    OverlayDepth, OverlayLabel, OverlayLine, ToolOverlay,
};
use glam::DVec3;
use gpui::*;
use ui::button::Button;
use ui::{v_flex, ActiveTheme as _, Sizable as _};

use crate::extend::viewport::{DebugOverlay, OverlayContext};
use crate::play_game::{ZoneBox, ZoneView};
use crate::state::LevelEditorState;

/// Its id among the debug overlays.
const ID: &str = "server_zones";
const FILE: &str = "zones.json";
/// A colour for each zone, by its place in the map; they repeat after these.
const COLORS: [[f32; 4]; 6] = [
    [0.95, 0.45, 0.35, 1.0],
    [0.35, 0.75, 0.95, 1.0],
    [0.55, 0.85, 0.35, 1.0],
    [0.95, 0.80, 0.30, 1.0],
    [0.75, 0.55, 0.95, 1.0],
    [0.35, 0.90, 0.75, 1.0],
];

/// The map's file and the level it is laid over, at a save count.
type Of = (PathBuf, Option<PathBuf>, u64);

#[derive(Default)]
struct Read {
    of: Option<Of>,
    /// `None` while it is read.
    seen: Option<Arc<Result<ZoneView, String>>>,
}

static READ: Mutex<Read> = Mutex::new(Read {
    of: None,
    seen: None,
});

pulsar_plugins::inventory::submit! {
    DebugOverlay {
        origin: pulsar_plugins::engine_origin!(),
        id: ID,
        menu_label: "Server Zones",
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

fn read() -> std::sync::MutexGuard<'static, Read> {
    READ.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Draw the zones over the open level into `overlay`.
pub(super) fn add_to(
    overlay: &mut ToolOverlay,
    state: &Arc<parking_lot::RwLock<LevelEditorState>>,
) {
    let Some(project) = engine_state::get_project_path() else {
        return;
    };
    let level = state.read().scene.current_scene.clone();
    let of = (
        Path::new(&project).join(FILE),
        level,
        crate::ui::streaming_findings::saves(),
    );
    let seen = {
        let mut read = read();
        if read.of.as_ref() != Some(&of) {
            *read = Read {
                of: Some(of.clone()),
                seen: None,
            };
            lay_out(of, state.clone());
        }
        read.seen.clone()
    };
    if let Some(Ok(view)) = seen.as_deref() {
        draw(overlay, view);
    }
}

fn lay_out(of: Of, state: Arc<parking_lot::RwLock<LevelEditorState>>) {
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Lay out server zones",
            "Level",
            editor_task_queue::TaskDuration::Short,
        ),
        move |task| {
            task.set_phase("Reading the zone map");
            let map = engine_fs::virtual_fs::read_to_string(&of.0)
                .map_err(|_| format!("There is no {FILE} at the root of the project."));
            let seen = map.and_then(|map| {
                crate::play_game::zone_view(&map, &state.read().scene.world())
                    .map_err(|error| format!("{FILE}: {error}"))
            });
            let mut read = read();
            if read.of.as_ref() == Some(&of) {
                read.seen = Some(Arc::new(seen));
            }
            Ok(())
        },
    );
}

fn color(view: &ZoneView, zone: &str) -> [f32; 4] {
    let number = view.zones.iter().position(|it| it == zone).unwrap_or(0);
    COLORS[number % COLORS.len()]
}

/// The edges of every box, in its zone's colour, and the zone's name over it.
fn draw(overlay: &mut ToolOverlay, view: &ZoneView) {
    for part in &view.boxes {
        let color = color(view, &part.zone);
        let corners = corners(part);
        // An edge joins two corners that differ along one axis.
        for from in 0..8 {
            for bit in [1, 2, 4] {
                if from & bit == 0 {
                    overlay.lines.push(OverlayLine {
                        from: corners[from].to_array(),
                        to: corners[from | bit].to_array(),
                        color,
                        width: 1.5,
                        depth: OverlayDepth::OnTop,
                    });
                }
            }
        }
        // The middle of the side up its own y: the corners with bit 1 set.
        let top = (corners[2] + corners[7]) * 0.5;
        overlay.labels.push(OverlayLabel {
            position: top.to_array(),
            text: part.zone.clone(),
            color,
        });
    }
}

/// The corners of a box in the world; bit 0 of the index picks x, bit 1 y and
/// bit 2 z.
fn corners(part: &ZoneBox) -> [DVec3; 8] {
    std::array::from_fn(|at| {
        let pick = |axis: usize| {
            if at & (1 << axis) == 0 {
                part.min[axis]
            } else {
                part.max[axis]
            }
        };
        part.to_world
            .transform_point3(DVec3::new(pick(0), pick(1), pick(2)))
    })
}

fn panel(_: &OverlayContext, cx: &mut App) -> AnyElement {
    let seen = read().seen.clone();
    let theme = cx.theme();
    let (foreground, muted) = (theme.foreground, theme.muted_foreground);
    let text = move |text: String| div().text_xs().text_color(foreground).child(text);
    let body = v_flex().gap_1();
    let body = match seen.as_deref() {
        None => body.child(text("Reading the zone map…".into())),
        Some(Err(why)) => body.child(text(why.clone())),
        Some(Ok(view)) => {
            let names = view.zones.iter().map(|zone| {
                let [r, g, b, a] = color(view, zone);
                div()
                    .text_xs()
                    .text_color(Hsla::from(Rgba { r, g, b, a }))
                    .child(zone.clone())
            });
            let problems = view.problems.iter().map(|why| text(why.clone()));
            body.children(names).children(problems)
        }
    };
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
                .child("Server Zones"),
        )
        .child(body)
        .child(
            div()
                .text_xs()
                .text_color(muted)
                .child("From zones.json. A side with no end is cut off past the level."),
        )
        .child(
            Button::new("reload-zones")
                .small()
                .label("Read again")
                .on_click(|_, _, _| read().of = None),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use engine_backend::subsystems::render::helio_renderer::ToolOverlay;
    use glam::DMat4;

    use super::{draw, COLORS};
    use crate::play_game::{ZoneBox, ZoneView};

    #[test]
    fn each_zone_is_drawn_in_its_colour_with_its_name() {
        let part = |zone: &str| ZoneBox {
            zone: zone.into(),
            to_world: DMat4::IDENTITY,
            min: [-256.0, 0.0, 0.0],
            max: [256.0, 256.0, 64.0],
        };
        let view = ZoneView {
            zones: vec!["east".into(), "west".into()],
            boxes: vec![part("east"), part("west")],
            problems: Vec::new(),
        };
        let mut overlay = ToolOverlay::default();
        draw(&mut overlay, &view);
        assert_eq!(overlay.lines.len(), 24);
        assert_eq!(overlay.lines[0].color, COLORS[0]);
        assert_eq!(overlay.lines[12].color, COLORS[1]);
        let names: Vec<_> = overlay.labels.iter().map(|it| it.text.as_str()).collect();
        assert_eq!(names, ["east", "west"]);
        // On the top of the box, over its middle.
        assert_eq!(overlay.labels[0].position, [0.0, 256.0, 32.0]);
    }
}
