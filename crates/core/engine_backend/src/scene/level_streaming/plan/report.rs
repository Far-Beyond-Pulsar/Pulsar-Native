//! Why objects of a streaming level stay in the world: the same analysis the
//! split makes, changing nothing.

use std::collections::{BTreeMap, HashSet};

use super::{own_reaches, StreamingSettings, Tree};
use crate::scene::hierarchy_transform::file_has_world_space_transforms;
use crate::scene::runtime_level::{version_string, PreparedLevelFile};

/// Why an object may not leave the world.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeptReason {
    Camera,
    /// It defines a coordinate space or belongs to a content space.
    CoordinateSpace,
    /// A component's class declares no reach.
    UndeclaredClass(String),
    /// A component's class declares a reach but this one has none (a mesh
    /// that is not a `.mesh` file, a directional light).
    UnknownReach(String),
    /// The object with this id names it.
    ReferencedBy(String),
    /// The level's World Settings name it.
    ReferencedByLevel,
    /// A saved game mentions it.
    KeptBySave,
    /// A legacy Blueprint binding.
    BlueprintBinding,
}

/// The objects one cause keeps in the world.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptGroup {
    pub reason: KeptReason,
    /// The objects the reason is about.
    pub causes: Vec<String>,
    /// How many objects with components stay because of them.
    pub objects: usize,
}

/// What streams and what stays. Counts objects that have components: the
/// others cost next to nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StreamingReport {
    pub streaming: usize,
    /// In the order of their reasons.
    pub kept: Vec<KeptGroup>,
}

impl StreamingReport {
    /// How many objects stay.
    pub fn kept_objects(&self) -> usize {
        self.kept.iter().map(|group| group.objects).sum()
    }
}

impl PreparedLevelFile {
    /// The name of the object `id`, for showing a report.
    pub fn object_name(&self, id: &str) -> Option<&str> {
        self.file
            .objects
            .iter()
            .find(|object| object.id == id)
            .map(|object| object.name.as_str())
    }

    /// Why parts of this level would stay in the world. `None` for a level
    /// that does not stream. Decodes every component: for a worker.
    pub fn streaming_report(&self) -> Option<StreamingReport> {
        profiling::profile_scope!("level_streaming::report");
        let settings = StreamingSettings::of(&self.file.world_settings)?;
        if file_has_world_space_transforms(&version_string(&self.file.version)) {
            return None;
        }
        let tree = Tree::of(&self.file, &own_reaches(), &HashSet::new());
        let (units, held) = tree.split(settings);
        let with_components = |top: usize| {
            tree.objects_of(top)
                .into_iter()
                .filter(|object| tree.has_components[*object])
                .count()
        };
        let streaming = units.into_iter().map(with_components).sum();

        let mut kept: BTreeMap<&KeptReason, (Vec<String>, usize)> = BTreeMap::new();
        for top in held {
            // The nearest one to the top that says why.
            let cause = tree
                .objects_of(top)
                .into_iter()
                .find_map(|at| Some((at, tree.reasons[at].as_ref()?)));
            let Some((at, reason)) = cause else {
                continue;
            };
            let group = kept.entry(reason).or_default();
            group.0.push(self.file.objects[at].id.clone());
            group.1 += with_components(top);
        }
        let kept = kept
            .into_iter()
            .map(|(reason, (mut causes, objects))| {
                causes.sort_unstable();
                KeptGroup {
                    reason: reason.clone(),
                    causes,
                    objects,
                }
            })
            .collect();
        Some(StreamingReport { streaming, kept })
    }
}
