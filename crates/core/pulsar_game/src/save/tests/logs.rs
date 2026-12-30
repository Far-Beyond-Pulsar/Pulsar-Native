//! What several servers of one world write into the same log is in all their
//! worlds and those of the players, in one order.

use super::gateway::{World, NORTH, SOUTH, WEST};
use super::zones::land_project;
use super::*;
use crate::logs::diary::{lines, write};
use crate::tick::TickLoop;

/// Something that every zone has, which belongs to none.
const WALL: &str = "wall";

/// The zones' level, whose wall has a diary with a line that the level brings.
fn project_with_a_diary() -> Project {
    let dir = land_project(1);
    let path = dir.path().join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    let diary = json!({ "class_name": "Diary", "enabled": true, "data": { "enabled": true } });
    level["components"][WALL] = json!([diary]);
    std::fs::write(path, level.to_string()).unwrap();
    dir
}

/// Tick until every server and player has the same `count` lines.
#[track_caller]
fn all_have(world: &mut World, count: usize) -> Vec<u32> {
    fn games(world: &World) -> impl Iterator<Item = &TickLoop> {
        world.zones.iter().flatten().chain(&world.players)
    }
    world.until("they all have the same lines", |world| {
        let mut all = games(world).map(|game| lines(game, WALL));
        let first = all.next().expect("a server");
        first.len() == count && all.all(|other| other == first)
    });
    let mut all: Vec<_> = games(world).map(|game| lines(game, WALL)).collect();
    all.swap_remove(0)
}

fn sorted(mut lines: Vec<u32>) -> Vec<u32> {
    lines.sort_unstable();
    lines
}

#[test]
fn what_servers_write_is_in_every_world() {
    let mut world = World::of(project_with_a_diary());
    write(world.zone(NORTH), WALL, 1, 0..3);
    write(world.zone(SOUTH), WALL, 2, [10, 11]);
    all_have(&mut world, 5);
    // It goes on after what it knows of.
    write(world.zone(WEST), WALL, 3, [20]);
    assert_eq!(all_have(&mut world, 6).last(), Some(&20));

    // Who comes late has all of it, and hears what is new from any server.
    world.join();
    all_have(&mut world, 6);
    (0..3).for_each(|zone| write(world.zone(zone), WALL, zone as u32 + 1, [30]));
    all_have(&mut world, 9);

    // One server is away while much is written, some of it by itself before
    // anyone could hear of it.
    world.rest();
    world.zones[WEST] = None;
    write(world.zone(NORTH), WALL, 1, 100..20_100);
    write(world.zone(SOUTH), WALL, 2, [40]);
    world.join();
    world.rest();
    world.start(WEST);
    let all = all_have(&mut world, 20_010);
    let ours: Vec<u32> = all.into_iter().filter(|line| *line >= 100).collect();
    assert_eq!(ours, sorted(ours.clone()), "each server's in its order");

    // The one who wrote most of it comes back, as someone else.
    world.zones[NORTH] = None;
    world.start(NORTH);
    write(world.zone(NORTH), WALL, 4, [50]);
    let all = all_have(&mut world, 20_011);
    assert!(all.contains(&50));
}
