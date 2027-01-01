use std::collections::HashSet;

use engine_backend::scene::level_instances::InternalPart;
use engine_backend::scene::{Name, SceneWorldExt, SpawnObject, Visibility};
use pulsar_scenedb::{Entity, World};

use super::*;
use crate::scene_edit::objects::HierarchyWatch;

/// Rows that follow a world as the panel's do.
struct Followed {
    watch: HierarchyWatch,
    rows: HierarchyRows,
    expanded: HashSet<String>,
}

impl Followed {
    fn new(world: &World, expanded: HashSet<String>) -> Self {
        let mut followed = Self {
            watch: HierarchyWatch::new(world),
            rows: HierarchyRows::default(),
            expanded,
        };
        followed.take_in(world, &HierarchyChanges::everything());
        followed
    }

    fn take_in(&mut self, world: &World, changes: &HierarchyChanges) {
        let expanded = &self.expanded;
        self.rows
            .update(world, changes, Vec::new(), &|id| expanded.contains(id));
    }

    /// How many rows the changes since the last call made it read.
    fn follow(&mut self, world: &World) -> usize {
        let before = self.rows.reads;
        let changes = self.watch.poll(world);
        assert!(!changes.all);
        self.take_in(world, &changes);
        self.rows.reads - before
    }

    fn toggle(&mut self, world: &World, id: &str) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        let expanded = &self.expanded;
        self.rows.walk(world, &|id| expanded.contains(id));
    }

    fn drawn(&self) -> (Vec<String>, usize, Vec<String>) {
        let rows = self.rows.shown.iter().map(|row| {
            let row = row.borrow();
            format!(
                "{:?} {} {:?} {:?} {:?}",
                row.object, row.is_selected, row.class_role, row.movability, row.others
            )
        });
        (self.rows.roots.to_vec(), self.rows.count, rows.collect())
    }
}

fn object(world: &mut World, name: &str, parent: Option<Entity>) -> Entity {
    world
        .spawn_object(SpawnObject::new(name).with_parent(parent))
        .unwrap()
}

fn id(world: &World, entity: Entity) -> String {
    world.stable_id_of(entity).unwrap().to_string()
}

#[test]
fn following_agrees_with_reading_everything_after_any_edit() {
    let mut world = World::new();
    let mut objects: Vec<Entity> = Vec::new();
    let mut followed = Followed::new(&world, HashSet::new());
    // A small xorshift: the same edits every run.
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = |below: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % below.max(1) as u64) as usize
    };
    for step in 0..4000 {
        let pick = objects.get(random(objects.len())).copied();
        let other = objects.get(random(objects.len())).copied();
        match (random(12), pick) {
            (0..=2, _) | (_, None) => objects.push(object(&mut world, "new", pick)),
            // A cycle is refused and changes nothing.
            (3..=4, Some(entity)) => {
                let _ = world.reparent(entity, other);
            }
            (5, Some(entity)) => {
                let _ = world.reparent(entity, None);
            }
            (6, Some(entity)) => {
                world.move_sibling_up(entity);
            }
            (7, Some(entity)) => {
                world.insert(entity, Name(format!("renamed {step}")));
            }
            (8, Some(entity)) => {
                world.get_mut::<Visibility>(entity).unwrap().visible = random(2) == 0;
            }
            (9, Some(entity)) => {
                let picked: Vec<Entity> = other.into_iter().chain([entity]).collect();
                world.select_all(&picked);
            }
            (10, Some(entity)) if random(6) == 0 => {
                world.despawn_tree(entity);
                objects.retain(|object| world.is_alive(*object));
            }
            (_, Some(entity)) => {
                let id = id(&world, entity);
                followed.toggle(&world, &id);
            }
        }
        // Several edits between two frames as well as one.
        if random(3) == 0 {
            followed.follow(&world);
            let fresh = Followed::new(&world, followed.expanded.clone());
            assert_eq!(followed.drawn(), fresh.drawn(), "step {step}");
        }
    }
    assert!(followed.rows.shown.len() > 20, "the test covers a tree");
}

/// A hundred folders of ten objects; the first folder is expanded.
fn folders() -> (World, Vec<(Entity, Vec<Entity>)>, Followed) {
    let mut world = World::new();
    let folders: Vec<_> = (0..100)
        .map(|_| {
            let folder = object(&mut world, "folder", None);
            let inside = (0..10).map(|_| object(&mut world, "object", Some(folder)));
            (folder, inside.collect::<Vec<_>>())
        })
        .collect();
    let first = id(&world, folders[0].0);
    let followed = Followed::new(&world, HashSet::from([first]));
    (world, folders, followed)
}

#[test]
fn an_edit_reads_only_the_rows_it_changes() {
    let (mut world, folders, mut followed) = folders();
    let (first, inside) = &folders[0];
    assert_eq!(followed.rows.reads, 110, "what is shown, not the level");
    assert_eq!(followed.rows.count, 1100);

    world.select(Some(inside[0]));
    assert_eq!(followed.follow(&world), 0);
    world.insert(inside[0], Name("renamed".into()));
    assert_eq!(followed.follow(&world), 1);
    world.insert(folders[5].1[0], Name("not shown".into()));
    assert_eq!(followed.follow(&world), 0);
    object(&mut world, "new", Some(*first));
    assert_eq!(followed.follow(&world), 2, "the folder and the object");
    world.reparent(inside[1], Some(folders[1].0)).unwrap();
    assert_eq!(followed.follow(&world), 3, "it and both folders");
    world.despawn_tree(folders[2].0);
    assert_eq!(followed.follow(&world), 0);
    // What is in the folder looks hidden too.
    world.get_mut::<Visibility>(*first).unwrap().visible = false;
    assert_eq!(followed.follow(&world), 11);
}

#[test]
fn a_generated_part_has_no_row_and_is_not_counted() {
    let (mut world, folders, mut followed) = folders();
    let (first, inside) = &folders[0];
    let shown = followed.rows.shown.len();
    let part = object(&mut world, "part", Some(*first));
    world.insert(
        part,
        InternalPart {
            owner: *first,
            instance: inside[0],
        },
    );
    followed.follow(&world);
    assert_eq!(followed.rows.shown.len(), shown);
    assert_eq!(followed.rows.count, 1100);
}

/// The names of the rows shown, in order.
fn names(followed: &Followed) -> Vec<String> {
    let rows = followed.rows.shown.iter();
    rows.map(|row| row.borrow().object.name.clone()).collect()
}

fn search(followed: &mut Followed, world: &World, text: &str) {
    let expanded = &followed.expanded;
    followed
        .rows
        .search(world, text, &|id| expanded.contains(id));
}

#[test]
fn a_search_shows_what_it_finds_under_closed_objects() {
    let mut world = World::new();
    let town = object(&mut world, "Town", None);
    let house = object(&mut world, "House", Some(town));
    object(&mut world, "Red Lamp", Some(house));
    object(&mut world, "Chair", Some(house));
    object(&mut world, "Tree", Some(town));
    object(&mut world, "Lamp post", None);
    let mut followed = Followed::new(&world, HashSet::new());

    search(&mut followed, &world, " LAMP ");
    assert_eq!(names(&followed), ["Town", "House", "Red Lamp", "Lamp post"]);

    search(&mut followed, &world, "no such thing");
    assert!(names(&followed).is_empty());

    // What was closed is closed again.
    search(&mut followed, &world, "");
    assert_eq!(names(&followed), ["Town", "Lamp post"]);
}

#[test]
fn a_search_follows_edits_reading_only_what_they_touched() {
    let mut world = World::new();
    let folder = object(&mut world, "Folder", None);
    let rock = object(&mut world, "Rock", Some(folder));
    for n in 0..50 {
        object(&mut world, &format!("Bush {n}"), Some(folder));
    }
    let mut followed = Followed::new(&world, HashSet::new());
    search(&mut followed, &world, "rock");
    assert_eq!(names(&followed), ["Folder", "Rock"]);

    // A rename that ends the match, and one that starts it again.
    world.get_mut::<Name>(rock).unwrap().0 = "Stone".into();
    assert!(followed.follow(&world) <= 1);
    assert!(names(&followed).is_empty());
    world.get_mut::<Name>(rock).unwrap().0 = "Rocky".into();
    followed.follow(&world);
    assert_eq!(names(&followed), ["Folder", "Rocky"]);

    let added = object(&mut world, "Small rock", None);
    assert!(followed.follow(&world) <= 1);
    assert_eq!(names(&followed), ["Folder", "Rocky", "Small rock"]);

    world.despawn_tree(added);
    followed.follow(&world);
    assert_eq!(names(&followed), ["Folder", "Rocky"]);
}
