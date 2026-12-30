//! Skinned meshes and the poses that drive them, between kinds that do not
//! link each other: the meshes own the skinned mesh (its asset, skin
//! weights, inverse binds and the joint palette it draws with), the
//! animation plugin owns the skeletal pose (graphs, Montages, root motion,
//! the physics blend), and a physics rig reads and drives that pose.
//!
//! - [`SkinnedMeshAccess`]: submitted by the meshes. An animator finds the
//!   skinned mesh it drives, reads which skeleton the mesh is bound to and
//!   shows a pose on it; the mesh turns the pose into its palette.
//! - [`SharedPose`]: a pose many meshes show at once. How large each mesh is
//!   on the screen ([`SkinnedMeshAccess::span`]) tells the animator which of
//!   its characters may share.
//! - [`SkeletalPoseAccess`]: a pose a physics rig reads and takes over bones
//!   of. The animation plugin submits one for its animators; the meshes
//!   submit one ([`SkeletalPoseAccess::of_mesh`]) for the skinned meshes no
//!   animator drives, so a mesh with no animator still has a pose.
//!
//! The animator and the skinned mesh are split: an animated pose is
//! the animator's, the bind poses and the palette are the mesh's.
//! Which side holds a mesh's pose follows [`SkinnedMeshAccess::set_animated`]:
//! the animator names the meshes it drives each frame, and every other mesh
//! holds its own. A change of side is a write to the mesh, so what follows
//! its changes sees an animator added or removed during play.
//!
//! While a plugin is disabled its access is absent and the other side has
//! nothing to drive.

use pulsar_scenedb::{ComponentId, Entity, World};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;

/// What a skinned mesh instance is bound to: its skeletal mesh asset and the
/// skeleton the mesh's header names (stable asset ids).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SkinBinding {
    pub mesh: Option<String>,
    pub skeleton: Option<String>,
}

/// The named values that come with a pose, as its animations and their graph
/// have them. A mesh takes those named like its morph targets as the targets'
/// weights.
pub type PoseCurves = Arc<BTreeMap<String, f32>>;

/// A pose many skinned meshes show at once: characters too small on the screen
/// for anyone to see that they move alike. It never changes, so what a mesh
/// derives from it (its skinned vertices) is made once, however many show it
/// and for however long.
#[derive(Debug)]
pub struct SharedPose {
    id: u64,
    /// The skeleton's bone ids, in pose order.
    pub bones: Arc<[String]>,
    /// One model-space matrix per bone.
    pub pose: Vec<[[f32; 4]; 4]>,
    pub curves: PoseCurves,
}

impl SharedPose {
    pub fn new(bones: Arc<[String]>, pose: Vec<[[f32; 4]; 4]>, curves: PoseCurves) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self {
            id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            bones,
            pose,
            curves,
        }
    }

    /// No other shared pose of this process has this number.
    pub fn id(&self) -> u64 {
        self.id
    }
}

/// A pose of one instance's own.
pub struct OwnPose {
    pub instance: Entity,
    /// Names each matrix of `pose` (skeleton bone ids, in the same order;
    /// shared, so a pose a frame copies no names).
    pub bones: Arc<[String]>,
    /// One model-space matrix per bone. Empty returns the mesh to its bind
    /// pose.
    pub pose: Vec<[[f32; 4]; 4]>,
    pub curves: PoseCurves,
}

/// How an animator reaches skinned meshes (the meshes submit the one).
pub struct SkinnedMeshAccess {
    /// The package that submitted it: skipped while its plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"meshes.skinned"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    /// `owner`'s `ordinal`-th skinned mesh instance (or `owner` itself when
    /// it holds the mesh), the one the owner's `ordinal`-th animator drives.
    pub instance: fn(world: &World, owner: Entity, ordinal: u32) -> Option<Entity>,
    /// What `instance` is bound to; `None` when it is not a skinned mesh.
    pub binding: fn(world: &World, instance: Entity) -> Option<SkinBinding>,
    /// A number for what `instance` is bound to: another one when its mesh or
    /// skeleton is. `None` when it is not a skinned mesh.
    pub bound: fn(world: &World, instance: Entity) -> Option<u64>,
    /// How much of the view's height `instance` spans where it is seen
    /// largest, or would if it were in view. `None` when nothing draws it (no
    /// renderer, or it has not been drawn yet).
    pub span: fn(world: &World, instance: Entity) -> Option<f32>,
    /// Show each pose on its instance until [`Self::show_poses`] shows one of
    /// the instance's own: a frame's whole crowd at once. What is not a
    /// skinned mesh is passed over.
    pub show_shared: fn(world: &mut World, shown: &[(Entity, Arc<SharedPose>)]),
    /// Show each pose on its instance: a frame's whole cast at once. What is
    /// not a skinned mesh is passed over.
    pub show_poses: fn(world: &mut World, shown: Vec<OwnPose>),
    /// The meshes animators drive now: every other skinned mesh holds its own
    /// pose. The animator calls this once a frame.
    pub set_animated: fn(world: &mut World, animated: &HashSet<Entity>),
}

impl pulsar_plugins::Contribution for SkinnedMeshAccess {
    const CATEGORY: &'static str = "animation.skinned_mesh_access";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SkinnedMeshAccess);

/// The enabled skinned mesh access, if the meshes plugin is enabled.
pub fn skinned_mesh_access() -> Option<&'static SkinnedMeshAccess> {
    pulsar_plugins::registered::<SkinnedMeshAccess>().next()
}

/// An animated skeleton as another kind reads it: the skeletal mesh it
/// drives (its asset id), its skeleton's bone ids and each bone's
/// model-space pose as the animation evaluated it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SkeletalPose {
    pub mesh: Option<String>,
    pub bone_ids: Vec<String>,
    pub bone_world_pose: Vec<[[f32; 4]; 4]>,
}

/// How a physics rig reads and drives skeletons: the animation plugin's
/// animators, and the meshes' own pose where there is none.
pub struct SkeletalPoseAccess {
    /// The package that submitted it: skipped while its plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the registration within its plugin (`"animation.pose"`): what
    /// the plugin catalog lists it by.
    pub name: &'static str,
    /// The instances are skinned meshes holding their own pose, not
    /// animators.
    pub of_mesh: bool,
    /// The posed component's id (its rows' change journal).
    pub component: fn() -> ComponentId,
    /// The pose of `instance`; `None` when it has none to drive (a mesh an
    /// animator drives, or one still loading).
    pub pose: fn(world: &World, instance: Entity) -> Option<SkeletalPose>,
    /// Take over `bones` (`(bone index, model-space matrix)`) of `instance`;
    /// a matrix places and turns a bone, which keeps its scale. Its pose
    /// source keeps the rest. An empty list returns every bone to
    /// it. False when the instance is not ready or an entry is
    /// bad.
    pub drive_bones:
        fn(world: &mut World, instance: Entity, bones: Vec<(usize, [[f32; 4]; 4])>) -> bool,
    /// Return every bone of `instance` to its pose source.
    pub release_bones: fn(world: &mut World, instance: Entity),
}

impl pulsar_plugins::Contribution for SkeletalPoseAccess {
    const CATEGORY: &'static str = "animation.skeletal_pose_access";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SkeletalPoseAccess);

/// The animators' pose access, if the animation plugin is enabled.
pub fn skeletal_pose_access() -> Option<&'static SkeletalPoseAccess> {
    pulsar_plugins::registered::<SkeletalPoseAccess>().find(|access| !access.of_mesh)
}

/// The pose access of skinned meshes no animator drives, if the meshes
/// plugin is enabled.
pub fn mesh_pose_access() -> Option<&'static SkeletalPoseAccess> {
    pulsar_plugins::registered::<SkeletalPoseAccess>().find(|access| access.of_mesh)
}
