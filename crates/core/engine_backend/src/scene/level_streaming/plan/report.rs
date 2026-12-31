//! Why objects of a streaming level stay in the world: the same analysis the
//! split makes, changing nothing.

use std::collections::BTreeMap;

use pulsar_class::CLASS_INSTANCE;

use super::groups::Grouped;
use super::{own_reaches, Sizes, StreamingSettings, Tree};
use crate::scene::hierarchy_transform::file_has_world_space_transforms;
use crate::scene::runtime_level::{version_string, PreparedLevelFile};

/// Why an object may not leave the world.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum KeptReason {
    Camera,
    /// Someone said so ([`super::super::ALWAYS_LOADED_PROP`]).
    AlwaysLoaded,
    /// It defines a coordinate space or belongs to a content space.
    CoordinateSpace,
    /// A component's class declares no reach.
    UndeclaredClass(String),
    /// It is of the script class `class`, and the class is not put into cells.
    ScriptClass {
        class: String,
        why: ClassStays,
    },
    /// A component's class declares a reach but this one has none (a mesh
    /// that is not a `.mesh` file, a directional light).
    UnknownReach(String),
    /// A component's class acts by itself ([`StreamingRole::Behaviour`]).
    ///
    /// [`StreamingRole::Behaviour`]: crate::scene::level_streaming::StreamingRole::Behaviour
    BehaviourClass(String),
    /// A component's class is looked up from anywhere
    /// ([`StreamingRole::Resident`]).
    ///
    /// [`StreamingRole::Resident`]: crate::scene::level_streaming::StreamingRole::Resident
    ResidentClass(String),
    /// Nothing in it says how far it matters.
    NoExtent,
    /// The object with this id names it.
    ReferencedBy(String),
    /// Objects that stream name it, and going together they would be too many
    /// or too far apart.
    GroupTooLarge,
    /// The level's World Settings name it.
    ReferencedByLevel,
    /// A saved game mentions it.
    KeptBySave,
    /// A legacy Blueprint binding.
    BlueprintBinding,
}

/// Why a placed script class stays one object that acts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ClassStays {
    /// No [`pulsar_class::LevelStreamingComponent`] says that it may leave.
    NotAllowed,
    /// A construction script makes its objects, at load.
    ConstructionScript,
    /// It may leave, but what it consists of cannot be made before the load: the
    /// class or one of its components cannot be read, the class is turned off
    /// on the object, or the level already has one of its objects.
    CannotBeMade,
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
#[derive(Clone, Debug, PartialEq)]
pub struct StreamingReport {
    /// The sizes the level is to have: those the engine picks as the level is
    /// now, where it leaves them to the engine.
    pub sizes: StreamingSettings,
    /// How many objects with components stream.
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
        let sizes = Sizes::of(&self.file.world_settings)?;
        if file_has_world_space_transforms(&version_string(&self.file.version)) {
            return None;
        }
        let mut level = self.clone();
        let built = level.build_classes();
        let objects = &level.file.objects;
        let mut tree = Tree::of(&level.file, &own_reaches());
        let settings = sizes.review(&tree);
        let Grouped { units, held } = tree.group(&level.file, settings);
        // What a placed class is made of is one object for its author.
        let with_components = |top: usize| {
            let all = tree.objects_of(top).into_iter();
            all.filter(|at| tree.has_components[*at] && built.is_in_level(&objects[*at].id))
                .count()
        };
        let streaming = units.into_iter().flatten().map(with_components).sum();

        let mut kept: BTreeMap<KeptReason, (Vec<String>, usize)> = BTreeMap::new();
        for top in held {
            // The nearest one to the top that says why.
            let cause = tree
                .objects_of(top)
                .into_iter()
                .find_map(|at| Some((at, tree.reasons[at].as_ref()?)));
            let (at, reason) = cause.unwrap_or((top, &KeptReason::NoExtent));
            let reason = match reason {
                KeptReason::ReferencedBy(by) => {
                    KeptReason::ReferencedBy(built.in_level(by).to_owned())
                }
                KeptReason::UndeclaredClass(class) if class == CLASS_INSTANCE => {
                    let why = built.why_stays(&objects[at].id);
                    why.unwrap_or_else(|| reason.clone())
                }
                reason => reason.clone(),
            };
            let group = kept.entry(reason).or_default();
            group.0.push(built.in_level(&objects[at].id).to_owned());
            group.1 += with_components(top);
        }
        let kept = kept
            .into_iter()
            .map(|(reason, (mut causes, objects))| {
                causes.sort_unstable();
                KeptGroup {
                    reason,
                    causes,
                    objects,
                }
            })
            .collect();
        Some(StreamingReport {
            sizes: settings,
            streaming,
            kept,
        })
    }
}
