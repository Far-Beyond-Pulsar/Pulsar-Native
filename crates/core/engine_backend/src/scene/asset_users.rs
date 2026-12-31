//! Which objects of a scene use an asset.
//!
//! The world knows the entities whose components name one
//! (`World::asset_users`). Most are components of an object. The others hold an
//! asset for several components at once, as the shared instance of a material
//! does for every mesh that is drawn with it: only the plugin of those
//! components knows whom an instance is for, and submits an
//! [`AssetHolderRegistration`].

use std::collections::{HashMap, HashSet};

use pulsar_scene_model::attachments::owner_of;
use pulsar_scene_model::StableId;
use pulsar_scenedb::{AssetId, Entity, World};

/// Whom entities that belong to no object hold their assets for.
pub struct AssetHolderRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// Its stable id in the plugin catalog (`<kind>.<what>`).
    pub name: &'static str,
    /// Pairs of one of `holders` and a component (or object) that uses it. It
    /// may walk every component of the plugin: it is asked off the frame
    /// thread, when something is looked for.
    pub users_of: fn(world: &World, holders: &HashSet<Entity>) -> Vec<(Entity, Entity)>,
}

impl pulsar_plugins::Contribution for AssetHolderRegistration {
    const CATEGORY: &'static str = "scene.asset_holders";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(AssetHolderRegistration);

/// For each of `assets`, the objects of `world` that use it, themselves or
/// through an asset that needs it. It walks the world: call it off the frame
/// thread.
pub fn objects_using(world: &World, assets: &[AssetId]) -> Vec<Vec<Entity>> {
    let object_of = |user: Entity| {
        let object = owner_of(world, user).unwrap_or(user);
        world.get::<StableId>(object).map(|_| object)
    };
    let users = world.asset_users(assets);
    let all = users.iter().flatten().copied();
    let holders: HashSet<Entity> = all.filter(|user| object_of(*user).is_none()).collect();
    let mut held_for: HashMap<Entity, Vec<Entity>> = HashMap::new();
    if !holders.is_empty() {
        for registration in pulsar_plugins::registered::<AssetHolderRegistration>() {
            for (holder, user) in (registration.users_of)(world, &holders) {
                held_for.entry(holder).or_default().extend(object_of(user));
            }
        }
    }
    let objects = users.into_iter().map(|users| {
        let mut objects = Vec::new();
        for user in users {
            match object_of(user) {
                Some(object) => objects.push(object),
                None => objects.extend(held_for.get(&user).into_iter().flatten()),
            }
        }
        objects.sort_unstable_by_key(|object| object.0);
        objects.dedup();
        objects
    });
    objects.collect()
}
