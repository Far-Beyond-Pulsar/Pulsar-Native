//! Closure ledger: every exposed class, GPU schema, buffer key, pass
//! crate and lifecycle call site has a row, every row's facts match the
//! linked binary and the source tree, and every row is in its owner's
//! ledger (the engine's, or the plugin's that ships it).
//!
//! A failure prints the rows to add or correct, with `TODO` placeholders for
//! the human-owned columns.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

use scene_inventory::home::{self, Home, Homes};
use scene_inventory::ledger::{row_key, Disposition, Ledger, SchemaRow};
use scene_inventory::linked::{Linked, LinkedClass};
use scene_inventory::source::BufferGraph;
use scene_inventory::{ledger, linked, repo_root, source};

fn report(section: &str, problems: Vec<String>) {
    let files: Vec<String> = home::ledger_files(&repo_root())
        .iter()
        .map(|path| path.display().to_string())
        .collect();
    assert!(
        problems.is_empty(),
        "{section}: {} problem(s) in the ledgers ({})\n\n{}",
        problems.len(),
        files.join(", "),
        problems.join("\n")
    );
}

fn homes() -> &'static Homes {
    static HOMES: OnceLock<Homes> = OnceLock::new();
    HOMES.get_or_init(|| Homes::new(&repo_root()))
}

fn load() -> ledger::Ledger {
    ledger::load_all(&repo_root())
        .unwrap_or_else(|e| panic!("{e}"))
        .0
}

#[test]
fn every_linked_class_has_a_row() {
    report(
        "classes",
        ledger::check_classes(&load(), &linked::collect(), homes()),
    );
}

#[test]
fn unfinished_rows_match_unfinished_declarations() {
    let linked = linked::collect();
    assert!(
        !linked.unfinished.is_empty(),
        "no unfinished declarations are linked"
    );
    report(
        "unfinished classes",
        ledger::check_unfinished(&load(), &linked, homes()),
    );
}

#[test]
fn every_declared_world_component_is_linked() {
    let declared = source::declared_world_components(&repo_root());
    assert!(
        !declared.is_empty(),
        "the source scan found no world components"
    );
    report(
        "declared world components",
        ledger::check_declared_world_components(&declared, &linked::collect(), homes()),
    );
}

#[test]
fn every_linked_gpu_schema_has_a_row() {
    let root = repo_root();
    let graph = source::buffer_graph(&root);
    let registered = source::registered_gpu_schemas(&root, &source::editor_packages(&root));
    report(
        "schemas",
        ledger::check_schemas(&load(), &linked::collect(), &graph, &registered, homes()),
    );
}

#[test]
fn every_gpu_buffer_has_a_row() {
    report(
        "buffers",
        ledger::check_buffers(&load(), &source::buffer_graph(&repo_root()), homes()),
    );
}

#[test]
fn every_pass_crate_has_a_row() {
    let root = repo_root();
    let passes = source::pass_crates(&root);
    assert!(
        !passes.is_empty(),
        "no pass crates under the Helio submodule"
    );
    report(
        "passes",
        ledger::check_passes(&load(), &passes, &source::buffer_graph(&root), homes()),
    );
}

#[test]
fn every_lifecycle_call_site_has_a_row() {
    report(
        "sites",
        ledger::check_sites(&load(), &source::sites(&repo_root()), homes()),
    );
}

#[test]
fn every_row_has_a_disposition() {
    report("dispositions", ledger::check_dispositions(&load()));
}

/// A plugin's rows are in its own ledger (`plugins/vendor/<dir>/ledger.toml`),
/// the engine's in `crates/core/scene_inventory/ledger.toml`: a class in the
/// ledger of the plugin whose root registers it, a schema in its crate's, a
/// buffer in its producers', a pass crate and a call site in their
/// directory's.
#[test]
fn every_row_is_in_its_owners_ledger() {
    let root = repo_root();
    let (_, placed) = ledger::load_all(&root).unwrap_or_else(|e| panic!("{e}"));
    let homes = homes();
    let linked = linked::collect();
    let graph = source::buffer_graph(&root);
    let mut owner: BTreeMap<String, Home> = BTreeMap::new();
    for class in &linked.classes {
        owner.insert(row_key::class(&class.name), homes.class(class));
    }
    for schema in &linked.schemas {
        owner.insert(row_key::schema(&schema.path), homes.schema(&schema.path));
    }
    for key in graph.producers.keys().chain(graph.consumers.keys()) {
        owner.insert(row_key::buffer(key), homes.buffer(key, &graph));
    }
    for pass in source::pass_crates(&root) {
        owner.insert(row_key::pass(&pass.package), homes.pass(&pass));
    }
    for (pattern, file) in source::sites(&root).keys() {
        owner.insert(row_key::site(pattern, file), homes.of_path(file));
    }
    let problems = home::misplaced(&placed, &owner)
        .into_iter()
        .map(|(row, file)| format!("{row} belongs in {file} (it is in {})", placed[&row]))
        .collect();
    report("homes", problems);
}

/// SceneDB's implementation is part of this binary: no check loads
/// `scenedb_impl` from disk, so none depends on whether it was built first.
#[test]
fn the_checks_load_no_implementation_library() {
    static LOADED: AtomicBool = AtomicBool::new(false);
    linked::collect();
    // Told at once if the library was loaded.
    pulsar_scenedb::boundary::on_load(|_| LOADED.store(true, Ordering::SeqCst));
    assert!(
        !LOADED.load(Ordering::SeqCst),
        "scenedb_impl was loaded from disk"
    );
}

#[test]
fn a_missing_row_names_its_plugin_and_file() {
    let homes = Homes::from_parts(["demo"], [("demo_plugin", "plugins/vendor/demo")]);
    let linked = Linked {
        classes: vec![LinkedClass {
            name: "DemoComponent".into(),
            category: None,
            world_registered: true,
            own_gpu_columns: false,
            origin: Some("demo_plugin".into()),
        }],
        ..Linked::default()
    };
    let sites = BTreeMap::from([(
        (
            "add-component".into(),
            "plugins/vendor/demo/src/lib.rs".into(),
        ),
        1,
    )]);
    let ledger = Ledger::default();
    let mut problems = ledger::check_classes(&ledger, &linked, &homes);
    problems.extend(ledger::check_sites(&ledger, &sites, &homes));
    assert_eq!(problems.len(), 2, "{problems:?}");
    for problem in problems {
        assert!(
            problem.contains("plugins/vendor/demo/ledger.toml (plugin `demo`)"),
            "{problem}"
        );
    }
}

/// A host-only row that this binary does not link is still held to the source.
#[test]
fn an_unlinked_host_row_is_checked_against_the_source() {
    let ledger = Ledger {
        schemas: vec![SchemaRow {
            ty: "DemoRow".into(),
            path: "demo_api::host_rows::DemoRow".into(),
            buffers: vec!["demo_old".into()],
            clears_on_remove: true,
            releases_var_len: false,
            registered: false,
            writer: "a standalone host".into(),
            d: Disposition::default(),
        }],
        ..Ledger::default()
    };
    let check = |graph: &BufferGraph| {
        ledger::check_schemas(
            &ledger,
            &Linked::default(),
            graph,
            &Default::default(),
            &Homes::from_parts([], []),
        )
    };
    let mut graph = BufferGraph::default();
    assert_eq!(check(&graph).len(), 1, "no such type in source");
    graph
        .buffers_of_type
        .insert("DemoRow".into(), ["demo_new".to_string()].into());
    let problems = check(&graph);
    assert!(
        problems.len() == 1 && problems[0].contains("demo_new"),
        "{problems:?}"
    );
}

#[test]
fn a_submodule_that_is_not_checked_out_is_reported() {
    let gitmodules = "[submodule \"a\"]\n\tpath = plugins/vendor/a\n[submodule \"b\"]\n\tpath = plugins/vendor/b\n\
                      [submodule \"helio\"]\n\tpath = crates/renderer/helio\n[submodule \"ui\"]\n\tpath = crates/ui/x\n";
    assert_eq!(
        source::missing_checkouts(gitmodules, |path| path == "plugins/vendor/a"),
        ["plugins/vendor/b", "crates/renderer/helio"]
    );
}
