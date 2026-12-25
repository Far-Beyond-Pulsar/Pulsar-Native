//! What the events of a component's assets cost, against `event_budgets.txt`:
//! the event cache cold and warm, a palette rebuild and a Blueprint compile.
//!
//! The file is a ratchet. The number of sources asked is exact: a line that
//! measures more fails, and one that measures less fails too, until the file says
//! the lower number. The times are ceilings of an optimized build, checked against
//! the best of several runs; an unoptimized one is given [`UNOPTIMIZED`] times as
//! much, so there the check only finds a change of kind (a file read where there
//! was none). The lines the plan has a budget for may not be written above it
//! (`docs/public/docs/engine-dev/scene-data/component-events.md`, "Budgets"). The measured table is
//! printed:
//!
//! ```text
//! cargo test --release -p installed_plugins --test plugin_contracts event_budgets:: -- --nocapture
//! ```

use std::path::Path;
use std::time::{Duration, Instant};

use engine_backend::{component_events_with, ComponentData, EventCache};
use installed_plugins::blueprint_editor_plugin::palette_nodes_from_files;
use installed_plugins::input_plugin::model::{
    ActionAsset, ActionRef, Asset, Entry, MappingAsset, ValueType,
};
use serde_json::{json, Value};

use crate::blueprint_event_assets::Project;

const BUDGETS: &str = include_str!("event_budgets.txt");

/// How much slower a build without optimization, on a busy machine, may be.
const UNOPTIMIZED: u32 = 20;

/// The plan's budgets: a lookup the cache answers, and a cold read.
const PLAN_HIT: Duration = Duration::from_millis(1);
const PLAN_COLD: Duration = Duration::from_millis(10);

/// One line of the file, or one measurement.
#[derive(Debug, PartialEq)]
struct Cost {
    /// Sources asked by one call; `None` where it goes through the process-wide
    /// cache, which other tests use too.
    sources: Option<u64>,
    time: Duration,
}

fn budget(name: &str) -> Cost {
    let line = BUDGETS
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| line.split('|').map(str::trim).collect::<Vec<_>>())
        .find(|fields| fields[0] == name)
        .unwrap_or_else(|| panic!("event_budgets.txt has no line `{name}`"));
    let [_, sources, micros] = line[..] else {
        panic!("three fields: {line:?}");
    };
    Cost {
        sources: sources.parse().ok(),
        time: Duration::from_micros(micros.parse().unwrap()),
    }
}

/// Holds `measured` against the line `name`; adds what is wrong to `failures`.
fn hold(name: &str, measured: Cost, plan: Option<Duration>, failures: &mut Vec<String>) {
    let budget = budget(name);
    eprintln!("{name:<40} {:?}, budget {:?}", measured, budget);
    if measured.sources != budget.sources {
        failures.push(format!(
            "{name}: asked {:?} sources, the file says {:?}. More is a regression; fewer is an \
             improvement: lower the line",
            measured.sources, budget.sources
        ));
    }
    let allowed = budget.time
        * if cfg!(debug_assertions) {
            UNOPTIMIZED
        } else {
            1
        };
    if measured.time > allowed {
        failures.push(format!(
            "{name}: took {:?}, allowed {allowed:?}",
            measured.time
        ));
    }
    if plan.is_some_and(|plan| budget.time > plan) {
        failures.push(format!(
            "{name}: the file allows more than the plan's {plan:?}"
        ));
    }
}

/// The best of `runs` calls: what the work costs, without what else the machine did.
fn best(runs: u32, mut call: impl FnMut()) -> Duration {
    (0..runs)
        .map(|_| {
            let started = Instant::now();
            call();
            started.elapsed()
        })
        .min()
        .unwrap()
}

/// A mapping `name` in `root` with `actions` actions of its own.
fn write_mapping(root: &Path, name: &str, actions: usize) -> Value {
    std::fs::create_dir_all(root.join("input")).unwrap();
    let mut mapping = MappingAsset::new();
    for index in 0..actions {
        let mut action = ActionAsset::new();
        action.identifier = format!("{name}_{index}");
        action.value_type = ValueType::Bool;
        let path = format!("input/{name}_{index}.inputaction");
        std::fs::write(root.join(&path), Asset::to_text(&action)).unwrap();
        mapping.categories[0].entries.push(Entry {
            id: index as u32 + 1,
            key: "Keyboard.Space".into(),
            action: Some(ActionRef::new(action.id.clone(), path)),
            enabled: true,
            ..Entry::default()
        });
    }
    let path = format!("input/{name}.inputmap");
    std::fs::write(root.join(&path), Asset::to_text(&mapping)).unwrap();
    json!({ "mapping": path })
}

fn player_inputs(mappings: &[Value]) -> Vec<ComponentData<'_>> {
    mappings
        .iter()
        .map(|data| ComponentData {
            slot_id: "slot",
            class_name: "PlayerInputComponent",
            enabled: true,
            data,
        })
        .collect()
}

#[test]
fn component_events_keep_their_budgets() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join("Pulsar")).unwrap();
    let one = [write_mapping(root, "One", 1)];
    let hundred = [write_mapping(root, "Hundred", 100)];
    let fifty: Vec<Value> = (0..50)
        .map(|index| write_mapping(root, &format!("Slot{index}"), 2))
        .collect();
    // The project's index and the plugins' registrations are made once.
    let _ = component_events_with(&EventCache::new(), root, &player_inputs(&one));

    let mut failures = Vec::new();
    // The plan's cold budget is for one mapping, not for a prefab of 50.
    for (what, mappings, actions, plan) in [
        ("1 action", &one[..], 1, Some(PLAN_COLD)),
        ("100 actions", &hundred, 100, Some(PLAN_COLD)),
        ("50 components", &fifty, 100, None),
    ] {
        let components = player_inputs(mappings);
        // The sources one call asks and the best time of several, on a cache `make` gives.
        let measure = |runs: u32, warm: Option<&EventCache>| {
            let once = |cache: &EventCache| {
                let before = cache.stats();
                let sets = component_events_with(cache, root, &components);
                let after = cache.stats();
                let offered: usize = sets
                    .iter()
                    .flat_map(|set| &set.catalog.families)
                    .flat_map(|family| &family.params)
                    .filter(|param| param.name == "action")
                    .map(|param| param.options.len())
                    .sum();
                assert_eq!(offered, actions, "{what}: every action is offered");
                after.misses - before.misses
            };
            let sources = match warm {
                Some(cache) => once(cache),
                None => once(&EventCache::new()),
            };
            let mut time = Duration::MAX;
            for _ in 0..runs {
                let fresh = warm.is_none().then(EventCache::new);
                let cache = warm.or(fresh.as_ref()).unwrap();
                let started = Instant::now();
                std::hint::black_box(component_events_with(cache, root, &components));
                time = time.min(started.elapsed());
            }
            Cost {
                sources: Some(sources),
                time,
            }
        };
        let cold = measure(5, None);
        hold(&format!("cold, {what}"), cold, plan, &mut failures);
        let cache = EventCache::new();
        let _ = component_events_with(&cache, root, &components);
        hold(
            &format!("hit, {what}"),
            measure(50, Some(&cache)),
            Some(PLAN_HIT),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// A palette rebuild and a project compile of the default player character, whose
/// assets the cache already holds.
#[test]
fn palette_and_compile_keep_their_budgets() {
    let project = Project::new();
    project.compile();
    let class = project.root().join("classes/Hero.class");
    let nodes = palette_nodes_from_files(&class).unwrap();
    assert!(
        nodes.iter().any(|node| node.contains("input.action")),
        "{nodes:?}"
    );

    let mut failures = Vec::new();
    let time = best(10, || drop(palette_nodes_from_files(&class).unwrap()));
    hold(
        "palette rebuild, hit",
        Cost {
            sources: None,
            time,
        },
        Some(PLAN_HIT),
        &mut failures,
    );
    let time = best(3, || project.compile());
    hold(
        "compile the project, hit",
        Cost {
            sources: None,
            time,
        },
        None,
        &mut failures,
    );
    assert!(failures.is_empty(), "{failures:#?}");
}
