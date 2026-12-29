//! A cut that hands over only what changed says the same as one that hands
//! over everything, whatever happened in between.

use std::collections::BTreeMap;
use std::time::Duration;

use super::keep::{come, keep, serve_in, Shelf};
use super::killed::Random;
use super::left::world_of;
use super::players::{project, put_under, roles_of, seat, serve, theirs, FIGHTER};
use super::*;

const WHO: [(i64, &str); 3] = [(1, "ann"), (2, "bob"), (3, "eve")];

/// The level of the players' tests, with instances of a class that makes a
/// child, some under others.
fn busy_project() -> Project {
    let dir = project();
    let root = dir.path();
    let slot = |id: &str, coins: i32| {
        json!({ "slot_id": id, "class_name": "VaultComponent", "enabled": true,
                "data": { "coins": coins, "label": id } })
    };
    let slots = json!({ "components":
        [slot("11111111-1111-4111-8111-111111111111", 1), slot(POUCH, 2)] });
    write_class(
        root,
        "Blade",
        "Blade-guid",
        Some(role_module("Blade", &[])),
        Some(slots.clone()),
    );
    write_class(root, "Hero", HERO, Some(hero_module()), Some(slots));
    pulsar_traits::TraitIndex::rebuild(root).unwrap();
    let path = root.join("test.level");
    let text = std::fs::read_to_string(&path).unwrap();
    let mut level: serde_json::Value = serde_json::from_str(&text).unwrap();
    for n in 0..6 {
        let id = format!("npc{n}");
        let mut object = level["objects"][0].clone();
        object["id"] = json!(id);
        object["parent"] = if n > 3 { json!("npc0") } else { json!(null) };
        level["objects"].as_array_mut().unwrap().push(object);
        level["components"][id] = json!([placed(HERO, "Hero")]);
    }
    std::fs::write(path, level.to_string()).unwrap();
    dir
}

/// Something happens to an object.
fn happen(game: &TickLoop, random: &mut Random, made: &mut u32) -> String {
    let mut store = game.scene_store.write();
    let world = &mut store.world;
    let mut all: Vec<(String, Entity)> = world
        .query::<&StableId>()
        .map(|(entity, id)| (id.0.clone(), entity))
        .collect();
    all.sort_by(|a, b| a.0.cmp(&b.0));
    let any = |random: &mut Random| all[random.below(all.len() as u64) as usize].clone();
    let (id, object) = any(random);
    let instances = attachments::instances(world, object);
    let vault = instances
        .iter()
        .copied()
        .find(|it| world.get::<VaultComponent>(*it).is_some());
    let number = random.below(1000);
    let what = random.below(20);
    match what {
        0..=3 => move_to(world, &id, [number as f64, 1.0, 2.0]),
        4..=6 => {
            if let Some(vault) = vault {
                world.get_mut::<VaultComponent>(vault).unwrap().coins = number as i32;
            }
        }
        7 => {
            let mut visible = world.get_mut::<Visibility>(object).unwrap();
            visible.visible = !visible.visible;
        }
        8..=11 => {
            let (_, parent) = any(random);
            // Not under itself; and a character would go with whoever has it.
            if world.get::<crate::roles::RoleEntity>(object).is_none() {
                let _ = world.reparent(object, (!number.is_multiple_of(4)).then_some(parent));
            }
        }
        12 => {
            if let Some(vault) = vault {
                attachments::set_enabled(world, vault, number.is_multiple_of(2));
            }
        }
        13 => {
            if let Some(vault) = vault {
                attachments::detach(world, vault);
            }
        }
        14 => {
            let vault = VaultComponent {
                coins: number as i32,
                ..VaultComponent::default()
            };
            pulsar_world_registry::attach_value(world, object, vault).unwrap();
        }
        15 | 16 => {
            *made += 1;
            let object = SpawnObject::new("Made").with_id(format!("made{made}"));
            let parent = (number.is_multiple_of(2)).then_some(any(random).1);
            world.spawn_object(object.with_parent(parent)).unwrap();
        }
        17 => {
            world.insert(object, engine_backend::scene::Name(format!("n{number}")));
        }
        18 => {
            let rule = pulsar_class::SaveGameComponent {
                saved: number.is_multiple_of(2),
            };
            pulsar_world_registry::attach_value(world, object, rule).unwrap();
        }
        // Roles end with their players.
        _ => {
            let mut tree = world.descendants_of(Some(object));
            tree.push(object);
            let is_role = |it: &Entity| world.get::<crate::roles::RoleEntity>(*it).is_some();
            if !tree.iter().any(is_role) {
                world.despawn_tree(object);
            }
        }
    }
    format!("{what} {number} {id}")
}

fn wounded(game: &TickLoop, player: i64, hits: i64) {
    let driver = game.scripts.as_ref().unwrap().lock().unwrap();
    let hero = driver.character_of(player);
    let store = game.scene_store.read();
    let hero = hero.and_then(|hero| store.world.stable_id_of(hero));
    let Some(hero) = hero.map(str::to_owned) else {
        return;
    };
    drop((driver, store));
    set_variable(game, &hero, FIGHTER, "hits", Value::Int(hits));
}

/// What the store has of the objects. The scripts count their ticks, and every
/// cut has all of them.
fn values(shelf: &Shelf) -> BTreeMap<String, serde_json::Value> {
    let books = shelf.books();
    let values = books.values.iter();
    let values = values.filter(|(key, _)| *key != "session" && !key.contains("/script/"));
    let read = |value: &Vec<u8>| {
        let json = match value.split_first() {
            Some((0, json)) => json.to_vec(),
            Some((_, rest)) => zstd::bulk::decompress(&rest[4..], 1 << 20).unwrap(),
            None => panic!("an empty value"),
        };
        let mut value: serde_json::Value = serde_json::from_slice(&json).unwrap();
        if let Some(fields) = value.as_object_mut() {
            fields.remove("scripts");
        }
        value
    };
    values
        .map(|(key, value)| (key.clone(), read(value)))
        .collect()
}

/// Is `before` what `after` is? The game went on between the two, so the clock
/// of the match, which is kept in steps, may be one step further.
fn same(before: Option<&serde_json::Value>, after: Option<&serde_json::Value>) -> bool {
    let clock = |value: Option<&serde_json::Value>| {
        value.and_then(|value| value.pointer("/rules/match_seconds")?.as_f64())
    };
    let mut before = before.cloned();
    if let (Some(then), Some(now)) = (clock(before.as_ref()), clock(after)) {
        if now == then + crate::scripting::driver::KEPT_CLOCK_STEP {
            before.as_mut().unwrap()["rules"]["match_seconds"] = now.into();
        }
    }
    before.as_ref() == after
}

#[test]
fn what_changed_adds_up_to_everything() {
    let rounds = std::env::var("PULSAR_NEWS_ROUNDS").ok();
    let rounds = rounds.and_then(|n| n.parse().ok()).unwrap_or(6);
    let dir = busy_project();
    for seed in 1..=rounds {
        let shelf = Shelf::default();
        let mut game = serve_in(dir.path(), Box::new(shelf.clone()), Duration::ZERO);
        let mut random = Random(seed);
        let mut made = 0;
        let mut happened = Vec::new();
        for cut in 0..25 {
            let here: Vec<_> = WHO
                .iter()
                .filter(|_| random.below(4) > 0)
                .copied()
                .collect();
            if random.below(3) == 0 {
                come(&mut game, &here);
            }
            happened.clear();
            for _ in 0..random.below(12) {
                happened.push(happen(&game, &mut random, &mut made));
                if random.below(3) == 0 {
                    game.tick_once();
                }
            }
            wounded(&game, 1 + random.below(3) as i64, random.below(100) as i64);
            keep(&mut game);
            let changed = values(&shelf);
            game.forget_last_cut();
            keep(&mut game);
            let whole = values(&shelf);
            let differ: Vec<_> = changed
                .keys()
                .chain(whole.keys())
                .filter(|key| !same(changed.get(*key), whole.get(*key)))
                .map(|key| {
                    let said = |all: &BTreeMap<_, serde_json::Value>| {
                        all.get(key).map(ToString::to_string).unwrap_or_default()
                    };
                    format!(
                        "{key}\n  changes: {}\n  whole:   {}",
                        said(&changed),
                        said(&whole)
                    )
                })
                .collect();
            let differ = differ.join("\n");
            assert!(
                differ.is_empty(),
                "seed {seed}, cut {cut}: {differ}\n{happened:?}"
            );
        }
    }
}

#[test]
fn what_a_class_makes_is_saved_wherever_its_instance_went() {
    let dir = busy_project();
    let made = format!("npc1#{POUCH}");
    let mut game = serve(dir.path(), None);
    seat(&mut game, &[(1, "ann")]);
    let hero = roles_of(&game, 1)[0].clone();
    // Given away, and given back.
    put_under(&game, "npc1", Some(&hero));
    save(&mut game, "taken");
    put_under(&game, "npc1", None);
    save(&mut game, "back");
    let loaded = world_of(&serve(dir.path(), Some("back")));
    assert!(loaded.contains_key("npc1") && loaded.contains_key(&made));

    // Its instance goes, and it stays.
    put_under(&game, &made, None);
    put_under(&game, "npc1", Some(&hero));
    save(&mut game, "apart");
    let mut game = serve(dir.path(), Some("apart"));
    let loaded = world_of(&game);
    assert!(!loaded.contains_key("npc1") && loaded.contains_key(&made));
    seat(&mut game, &[(1, "ann")]);
    let hers = theirs(&game, 1);
    assert!(hers.contains_key("npc1") && !hers.contains_key(&made));
    assert!(world_of(&game).contains_key(&made));
}
