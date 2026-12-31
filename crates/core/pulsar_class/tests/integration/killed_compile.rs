//! The editor is killed while it stores compiled modules, again and again: a module that calls
//! itself current is the one of that source. If it were an older one, Play would run what the
//! class was before the last edit, and would go on doing so.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

use pulsar_class::{ClassEntry, ClassId, ModuleStore};

const PROJECT: &str = "PULSAR_KILLED_COMPILE";
const KILLS: u64 = 40;

fn door(project: &Path) -> ClassEntry {
    ClassEntry {
        id: ClassId::from("0b9d6c3e-1d7a-4c2e-9a51-3f0c8d2b7e10"),
        name: "Door".into(),
        dir: project.join("Door.class"),
    }
}

/// The module of a source is its hash, some thousand times.
fn module_of(hash: &str) -> Vec<u8> {
    hash.repeat(5_000).into_bytes()
}

/// Not a test: the editor that the test below kills.
#[test]
#[ignore = "started by the test that kills it"]
fn the_compiler_that_is_killed() {
    let Ok(project) = std::env::var(PROJECT) else {
        return;
    };
    let project = Path::new(&project);
    let (store, door) = (ModuleStore::of_project(project), door(project));
    // The same few sources over and over: an edit can be taken back.
    for hash in ["one", "two", "three"].iter().cycle() {
        store
            .write(&door, "test", (*hash).to_owned(), &module_of(hash))
            .unwrap();
        println!("stored");
    }
}

#[test]
fn a_module_that_is_current_is_the_one_of_its_source() {
    let project = tempfile::tempdir().unwrap();
    let (store, door) = (
        ModuleStore::of_project(project.path()),
        door(project.path()),
    );
    let mut current = 0;
    for kill in 0..KILLS {
        let mut compiler = Command::new(std::env::current_exe().unwrap())
            .args(["killed_compile::the_compiler_that_is_killed", "--exact"])
            .args(["--ignored", "--nocapture", "--test-threads=1"])
            .env(PROJECT, project.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        // It is at work, and then somewhere in it.
        let mut says = BufReader::new(compiler.stdout.take().unwrap()).lines();
        assert!(says.any(|line| line.unwrap().ends_with("stored")));
        std::thread::sleep(Duration::from_micros(kill * 7_919 % 5_000));
        compiler.kill().unwrap();
        compiler.wait().unwrap();

        let module = std::fs::read(store.module_path(&door.id)).unwrap();
        assert!(
            ["one", "two", "three"]
                .iter()
                .any(|it| module == module_of(it)),
            "kill {kill}: half a module"
        );
        let source = store.source(&door.id).expect("the record is whole");
        if store.is_current(&door.id, &source.source_hash) && !source.source_hash.is_empty() {
            current += 1;
            assert!(
                module == module_of(&source.source_hash),
                "kill {kill}: the module of another source is current"
            );
        }
        // The next compile puts it right.
        store
            .write(&door, "test", "two".into(), &module_of("two"))
            .unwrap();
        assert!(store.is_current(&door.id, "two"));
        assert_eq!(
            std::fs::read(store.module_path(&door.id)).unwrap(),
            module_of("two")
        );
    }
    assert!(current < KILLS, "no kill came between two files");
}
