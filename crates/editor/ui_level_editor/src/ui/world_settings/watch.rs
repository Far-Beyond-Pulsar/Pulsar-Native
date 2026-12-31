//! What World Settings shows of a level, followed so that the panel draws
//! again only when some of it changed.
//!
//! The world's revision moves on every write: each frame of a gizmo drag,
//! each click on an object. The panel shows none of those. It shows the
//! level's settings, its render pipeline, the components a level holds once
//! (its sky) and which environment objects can still be added.

use std::path::PathBuf;

use engine_backend::scene::{
    attachments::ComponentOwner, ComponentAttachments, Name, Parent, StableId,
};
use engine_backend::subsystems::render::helio_renderer::pipelines::{
    pipeline_state, PipelineState,
};
use pulsar_scenedb::{ChangeCursor, ChangeRead, ComponentChange, Entity, World};

use crate::extend::{
    create_entries, environment_listings, level_component, level_component_sections,
    level_component_sections_for, LevelComponent,
};
use crate::state::LevelEditorState;
use crate::world_settings_data::WorldSettingsData;

/// See the module doc.
pub(crate) struct WorldSettingsWatch {
    /// The environment window also lists every light, fog volume and the like
    /// by name, so it draws again when any of them changes.
    lists_environment: bool,
    settings: WorldSettingsData,
    current_scene: Option<PathBuf>,
    pipeline: PipelineState,
    found: Found,
    /// The world's revision last looked at: with the same one, no journal
    /// needs reading.
    revision: Option<u64>,
    /// Which objects there are, their names and what is attached to them.
    objects: Vec<ChangeCursor>,
    /// The classes of the components shown.
    classes: Vec<ChangeCursor>,
    scratch: Vec<ComponentChange>,
}

/// What the panel looks up in the world.
#[derive(Default, PartialEq)]
struct Found {
    /// Each section's component, if the level has one.
    components: Vec<Option<FoundComponent>>,
    /// Whether each create entry is offered.
    offered: Vec<bool>,
}

#[derive(PartialEq)]
struct FoundComponent {
    instance: Entity,
    shown: LevelComponent,
    /// It comes from a class, so its properties have no reset.
    of_class: bool,
}

impl Found {
    fn read(world: &World, current_scene: Option<&std::path::Path>) -> Self {
        let components = level_component_sections_for(current_scene)
            .into_iter()
            .map(|section| {
                let (instance, _) = (section.find)(world)?;
                let shown = level_component(world, section.find)?;
                let class = crate::scene_edit::classes::class_root_of(world, &shown.object_id);
                Some(FoundComponent {
                    instance,
                    shown,
                    of_class: class.is_some(),
                })
            });
        let offered = create_entries()
            .into_iter()
            .filter_map(|entry| entry.offered)
            .map(|offered| offered(world));
        Self {
            components: components.collect(),
            offered: offered.collect(),
        }
    }

    fn shows(&self, instance: Entity) -> bool {
        let mut shown = self.components.iter().flatten();
        shown.any(|component| component.instance == instance)
    }
}

impl WorldSettingsWatch {
    pub(crate) fn new(state: &LevelEditorState, lists_environment: bool) -> Self {
        let world = state.scene.world();
        let mut classes: Vec<&str> = level_component_sections()
            .into_iter()
            .map(|section| section.class_name)
            .chain(environment_listings().into_iter().map(|it| it.class_name))
            .collect();
        classes.sort_unstable();
        classes.dedup();
        let classes = classes
            .into_iter()
            .filter_map(pulsar_world_registry::component_id_for_class)
            .map(|class| world.open_change_cursor_id(class))
            .collect();
        let objects = vec![
            world.open_change_cursor::<ComponentAttachments>(),
            world.open_change_cursor::<ComponentOwner>(),
            world.open_change_cursor::<Name>(),
            world.open_change_cursor::<Parent>(),
            world.open_change_cursor::<StableId>(),
        ];
        let mut watch = Self {
            lists_environment,
            settings: WorldSettingsData::default(),
            current_scene: None,
            pipeline: PipelineState::Unassigned,
            found: Found::default(),
            revision: None,
            objects,
            classes,
            scratch: Vec::new(),
        };
        drop(world);
        watch.poll(state);
        watch
    }

    /// Whether anything the panel shows changed since the last call. Cheap
    /// enough for every frame.
    /// Whether the level's settings themselves changed since the last
    /// [`Self::poll`]. Only the user changes these, also while a game plays.
    pub(crate) fn settings_edited(&self, state: &LevelEditorState) -> bool {
        state.scene.world_settings != self.settings
    }

    pub(crate) fn poll(&mut self, state: &LevelEditorState) -> bool {
        let mut changed = false;
        let scene = &state.scene;
        if scene.world_settings != self.settings {
            self.settings = scene.world_settings.clone();
            changed = true;
        }
        let another_level = scene.current_scene != self.current_scene;
        if another_level {
            self.current_scene = scene.current_scene.clone();
            changed = true;
        }
        let world = scene.world();
        let revision = Some(world.revision());
        if revision == self.revision && !changed {
            return false;
        }
        let first = self.revision.is_none();
        self.revision = revision;

        let pipeline = pipeline_state(self.settings.render_pipeline.as_deref());
        if pipeline != self.pipeline {
            self.pipeline = pipeline;
            changed = true;
        }

        self.scratch.clear();
        let mut lost = false;
        for cursor in &mut self.classes {
            lost |= world.read_changes(cursor, &mut self.scratch) == ChangeRead::Overflowed;
        }
        let values = !self.scratch.is_empty();
        changed |= lost || self.scratch.iter().any(|it| self.found.shows(it.entity));
        self.scratch.clear();
        for cursor in &mut self.objects {
            lost |= world.read_changes(cursor, &mut self.scratch) == ChangeRead::Overflowed;
        }
        if first || lost || values || another_level || !self.scratch.is_empty() {
            let found = Found::read(&world, self.current_scene.as_deref());
            changed |= self.lists_environment || found != self.found;
            self.found = found;
        }
        changed
    }
}

#[cfg(test)]
#[path = "watch_tests.rs"]
mod tests;
