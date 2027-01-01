//! The "Streaming Cells" overlay: the box of every cell the level streams in, as
//! the level is last saved. A worker works the cells out when the level is
//! opened and after each save.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use engine_backend::scene::level_streaming::PlannedCell;
use engine_backend::scene::RuntimeLevel;
use engine_backend::subsystems::render::helio_renderer::{OverlayDepth, OverlayLine, ToolOverlay};
use glam::DVec3;
use gpui::*;
use ui::{v_flex, ActiveTheme as _};

use crate::extend::viewport::{DebugOverlay, OverlayContext};
use crate::state::LevelEditorState;

/// Its id among the debug overlays.
const ID: &str = "streaming_cells";
/// The most cells drawn, the nearest ones: a large level has thousands.
const DRAWN: usize = 256;
const OBJECTS: [f32; 4] = [0.98, 0.75, 0.18, 0.9];
const SCENERY: [f32; 4] = [0.45, 0.70, 0.95, 0.7];

/// The level the cells are of, and the save count they were read at.
type Of = (PathBuf, u64);

#[derive(Default)]
struct Read {
    of: Option<Of>,
    /// `None` while they are worked out.
    cells: Option<Arc<Vec<PlannedCell>>>,
}

static READ: Mutex<Read> = Mutex::new(Read {
    of: None,
    cells: None,
});

pulsar_plugins::inventory::submit! {
    DebugOverlay {
        origin: pulsar_plugins::engine_origin!(),
        id: ID,
        menu_label: "Streaming Cells",
        debug_mode: None,
        panel,
        // Its lines go with the tool's (`add_to`).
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

/// Draw the cells of the open level into `overlay`, seen from `eye`.
pub(super) fn add_to(overlay: &mut ToolOverlay, state: &LevelEditorState, eye: DVec3) {
    let Some(path) = state.scene.current_scene.clone() else {
        return;
    };
    let of = (path, crate::ui::streaming_findings::saves());
    let cells = {
        let mut read = read();
        if read.of.as_ref() != Some(&of) {
            *read = Read {
                of: Some(of.clone()),
                cells: None,
            };
            work_out(of);
        }
        read.cells.clone()
    };
    if let Some(cells) = cells {
        overlay.lines.extend(lines(&cells, eye));
    }
}

fn work_out(of: Of) {
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Work out streaming cells",
            "Level",
            editor_task_queue::TaskDuration::Short,
        ),
        move |task| {
            task.set_phase("Reading the level");
            let cells = match RuntimeLevel::prepare_for_project(&of.0) {
                Ok(mut level) => level
                    .split_for_streaming(&HashSet::new())
                    .map_or_else(Vec::new, |split| split.planned_cells()),
                Err(error) => {
                    tracing::warn!("Streaming cells were not worked out: {error}");
                    Vec::new()
                }
            };
            let mut read = read();
            if read.of.as_ref() == Some(&of) {
                read.cells = Some(Arc::new(cells));
            }
            Ok(())
        },
    );
}

/// The corners of a cell's box in the world; bit 0 of the index picks x, bit 1
/// y and bit 2 z.
fn corners(cell: &PlannedCell) -> [DVec3; 8] {
    std::array::from_fn(|at| {
        let pick = |axis: usize| {
            if at & (1 << axis) == 0 {
                cell.min[axis]
            } else {
                cell.max[axis]
            }
        };
        cell.to_world
            .transform_point3(DVec3::new(pick(0), pick(1), pick(2)))
    })
}

/// The edges of the boxes of the [`DRAWN`] cells nearest to `eye`.
fn lines(cells: &[PlannedCell], eye: DVec3) -> Vec<OverlayLine> {
    let mut near: Vec<_> = cells
        .iter()
        .map(|cell| {
            let corners = corners(cell);
            let middle = (corners[0] + corners[7]) * 0.5;
            (middle.distance_squared(eye), cell.scenery, corners)
        })
        .collect();
    near.sort_unstable_by(|one, other| one.0.total_cmp(&other.0));
    near.truncate(DRAWN);
    let mut lines = Vec::new();
    for (_, scenery, corners) in near {
        // An edge joins two corners that differ along one axis.
        for from in 0..8 {
            for bit in [1, 2, 4] {
                if from & bit == 0 {
                    lines.push(OverlayLine {
                        from: corners[from].to_array(),
                        to: corners[from | bit].to_array(),
                        color: if scenery { SCENERY } else { OBJECTS },
                        width: 1.0,
                        depth: OverlayDepth::OnTop,
                    });
                }
            }
        }
    }
    lines
}

fn panel(_: &OverlayContext, cx: &mut App) -> AnyElement {
    let cells = read().cells.clone();
    let summary = match &cells {
        None => "Working out the cells…".to_string(),
        Some(cells) if cells.is_empty() => {
            "This level has no cells: streaming is off, or it was never saved.".to_string()
        }
        Some(cells) => {
            let objects: usize = cells.iter().map(|cell| cell.objects).sum();
            let drawn = cells.len().min(DRAWN);
            format!(
                "{} cells with {objects} objects; the nearest {drawn} are drawn.",
                cells.len()
            )
        }
    };
    let theme = cx.theme();
    let (foreground, muted) = (theme.foreground, theme.muted_foreground);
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
                .child("Streaming Cells"),
        )
        .child(div().text_xs().text_color(foreground).child(summary))
        .child(
            div().text_xs().text_color(muted).child(
                "As last saved. Yellow: cells with objects. Blue: cells that are only seen.",
            ),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::level_streaming::PlannedCell;
    use glam::{DMat4, DVec3};

    use super::{lines, DRAWN, OBJECTS, SCENERY};

    fn cell(at: f64, to_world: DMat4, scenery: bool) -> PlannedCell {
        PlannedCell {
            to_world,
            frame: None,
            min: [at, 0.0, 0.0],
            max: [at + 1.0, 1.0, 1.0],
            objects: 1,
            scenery,
            layer: None,
        }
    }

    #[test]
    fn a_cell_of_a_frame_is_drawn_where_the_frame_is() {
        let to_world = DMat4::from_translation(DVec3::new(0.0, 1.0e7, 0.0));
        let drawn = lines(&[cell(0.0, to_world, false)], DVec3::ZERO);
        assert_eq!(drawn.len(), 12);
        assert!(drawn.iter().all(|line| line.color == OBJECTS));
        assert_eq!(drawn[0].from, [0.0, 1.0e7, 0.0]);
        assert_eq!(drawn[0].to, [1.0, 1.0e7, 0.0]);
    }

    #[test]
    fn only_the_nearest_cells_are_drawn() {
        let cells: Vec<_> = (0..DRAWN + 10)
            .map(|at| cell(at as f64 * 2.0, DMat4::IDENTITY, at == 0))
            .collect();
        let drawn = lines(&cells, DVec3::ZERO);
        assert_eq!(drawn.len(), DRAWN * 12);
        assert_eq!(drawn[0].color, SCENERY);
        let farthest = drawn.iter().map(|line| line.to[0]).fold(0.0, f64::max);
        assert_eq!(farthest, (DRAWN - 1) as f64 * 2.0 + 1.0);
    }
}
