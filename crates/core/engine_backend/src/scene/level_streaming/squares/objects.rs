//! What of a split level is in which square.

use std::collections::HashMap;

use glam::DMat4;
use pulsar_scene::format::SceneFile;
use pulsar_scene_model::ComponentInstance;
use pulsar_scenedb::stream::FrameKey;

use super::super::grid::chunk_of;
use super::super::plan::{scale_of, StreamedCells};
use super::{content_of, SquareObject, SquareSettings};
use crate::scene::frames::{frame_key, LEVEL_FRAME};
use crate::scene::hierarchy_transform::to_matrix;
use crate::scene::runtime_level::{component_records_of, persisted_components};
use crate::scene::TransformValue;

/// One object that a stand-in shows, with what of it is shown.
pub(super) struct Shown {
    pub(super) object: SquareObject,
    pub(super) components: Vec<ComponentInstance>,
}

/// An object that others may be under.
struct Above {
    /// From its axes to the world's.
    world: DMat4,
    /// From its axes to those of the space it is in.
    placed: DMat4,
    is_frame: bool,
    is_visible: bool,
}

/// The frame that each space of the level is ([`super::super::plan::Cell::frame`]).
pub(super) fn frames_of(cells: &StreamedCells) -> Vec<FrameKey> {
    let moving = cells.frames.iter().map(|frame| frame_key(&frame.id));
    std::iter::once(LEVEL_FRAME).chain(moving).collect()
}

/// The objects of `cells` that leave the world by distance and have a component
/// that `assets` knows: it gives the files that one is made of. `resident` is
/// what stays of the level. The cells have to be in memory.
pub(super) fn shown_objects(
    resident: &SceneFile,
    cells: &StreamedCells,
    settings: &SquareSettings,
    mut assets: impl FnMut(&ComponentInstance) -> Option<Vec<String>>,
) -> Vec<Shown> {
    let frames = frames_of(cells);
    let mut above: HashMap<&str, Above> = HashMap::new();
    // What stays is there from everywhere, but others may be under it.
    place(resident, cells, &mut above);
    let files = cells.cells.iter().map(|cell| cell.file.as_deref());
    for file in files.clone().flatten() {
        place(file, cells, &mut above);
    }
    let mut shown = Vec::new();
    for (cell, file) in cells.cells.iter().zip(files) {
        let chunk = chunk_of(cell, frames[cell.frame]).id;
        let (Some(file), Some(square)) =
            (file, settings.square_of(cells.settings.cell_size, chunk))
        else {
            continue;
        };
        let persisted = persisted_components(&file.components);
        for object in &file.objects {
            let at = &above[object.id.as_str()];
            if !at.is_visible {
                continue;
            }
            let mut files = Vec::new();
            let mut components = Vec::new();
            for record in component_records_of(&persisted, object) {
                let component = ComponentInstance {
                    class_name: record.class_name,
                    enabled: record.enabled,
                    data: record.data,
                };
                if let Some(of) = assets(&component).filter(|_| component.enabled) {
                    files.extend(of);
                    components.push(component);
                }
            }
            if components.is_empty() {
                continue;
            }
            shown.push(Shown {
                object: SquareObject {
                    square,
                    at: at.placed,
                    content: content_of(object, &components),
                    assets: files,
                },
                components,
            });
        }
    }
    shown
}

/// Note where the objects of `file` are, which has parents before children.
fn place<'a>(file: &'a SceneFile, cells: &StreamedCells, all: &mut HashMap<&'a str, Above>) {
    for object in &file.objects {
        let own = to_matrix(&TransformValue {
            position: object.world_position(),
            rotation: object.world_rotation(),
            scale: object.world_scale(),
        });
        let parent = object.parent.as_deref().and_then(|id| all.get(id));
        let (world, space) = match parent {
            Some(parent) if parent.is_frame => (parent.world, scale_of(parent.world)),
            Some(parent) => (parent.world, parent.placed),
            None => (DMat4::IDENTITY, DMat4::IDENTITY),
        };
        let at = Above {
            world: world * own,
            placed: space * own,
            is_frame: cells.frames.iter().any(|frame| frame.id == object.id),
            is_visible: object.visible && parent.is_none_or(|parent| parent.is_visible),
        };
        all.insert(object.id.as_str(), at);
    }
}
