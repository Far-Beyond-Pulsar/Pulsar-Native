//! Files that are damaged, or are no level at all: reading one gives an error or
//! a level with its problems, and never a crash.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::*;

fn level_of(bytes: &[u8]) -> (tempfile::TempDir, PathBuf) {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("broken.level");
    std::fs::write(&path, bytes).unwrap();
    (folder, path)
}

/// Every way in that reads a level's file. None may panic.
fn read_every_way(path: &Path) -> bool {
    let read = read(path);
    let _ = read_text(path);
    let _ = file_version(path);
    let _ = objects_beside(path);
    read.is_ok()
}

#[test]
fn what_is_no_json_is_refused() {
    let deep = "[".repeat(100_000);
    let cases: [(&str, &[u8]); 7] = [
        ("empty", b""),
        ("text", b"not a level"),
        ("cut off", br#"{"version":"2.3","objects":[{"id":"a""#),
        ("not UTF-8", b"{\"version\":\"\xff\xfe\"}"),
        ("zeros", &[0; 64]),
        ("two values", b"{}{}"),
        ("too deep", deep.as_bytes()),
    ];
    for (what, bytes) in cases {
        let (_folder, path) = level_of(bytes);
        assert!(!read_every_way(&path), "{what}");
    }
}

/// JSON of another shape than a level's. Whether the level opens is for who
/// loads it to say.
#[test]
fn json_of_another_shape_does_not_crash() {
    for text in [
        "null",
        "5",
        r#""a level""#,
        "[]",
        "{}",
        r#"{"objects":5}"#,
        r#"{"objects":{}}"#,
        r#"{"objects":[1,null,"x",[]]}"#,
        r#"{"objects":[{"id":5,"parent":7,"name":[]}]}"#,
        r#"{"objects":[{"id":"a","parent":"a"}]}"#,
        r#"{"objects":[{"id":"a","parent":"b"},{"id":"b","parent":"a"}]}"#,
        r#"{"objects":[{"parent":"gone"},1]}"#,
        r#"{"objects":[{"id":"a"},{"id":"a","name":5}]}"#,
        r#"{"objects":[{"id":"a"},{"id":"a","name":"b"}],"components":"x"}"#,
        r#"{"objects":[{"id":"a"},{"id":"a","name":"b"}],"components":{"a":{"data":5}}}"#,
        r#"{"objects":[{"id":"a"},{"id":"a","name":"b"}],"components":{"a":[5,{"data":[]}]}}"#,
    ] {
        let (_folder, path) = level_of(text.as_bytes());
        read_every_way(&path);
    }
}

#[test]
fn damaged_object_files_are_left_out_and_named() {
    let (folder, path) =
        level_of(format!(r#"{{"version":"{SPLIT_VERSION}","metadata":5,"editor":[]}}"#).as_bytes());
    let part = folder.path().join("broken.objects").join("00");
    std::fs::create_dir_all(&part).unwrap();
    let files: [(&str, &[u8]); 5] = [
        ("empty", b""),
        ("cut_off", br#"{"descriptor":{"id":"a""#),
        ("no_descriptor", b"{}"),
        ("no_id", br#"{"descriptor":{"id":""}}"#),
        (
            "wrong_types",
            br#"{"descriptor":{"id":"b","classes":5},"object":[]}"#,
        ),
    ];
    for (name, bytes) in files {
        std::fs::write(part.join(format!("{name}.object")), bytes).unwrap();
    }
    let read = read(&path).expect("the level opens without them");
    assert_eq!(read.problems.len(), files.len(), "{:?}", read.problems);
    assert!(read
        .problems
        .iter()
        .all(|problem| matches!(problem, Problem::Unreadable { .. })));
    assert_eq!(read.level["objects"], Value::Array(Vec::new()));
}

#[test]
fn a_level_that_cannot_be_read_says_which_and_why() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken.level");
    let said = |path: &std::path::Path| format!("{:#}", crate::read(path).err().unwrap());
    assert!(said(&path).contains("broken.level"), "{}", said(&path));
    std::fs::write(&path, b"{ nope").unwrap();
    let error = said(&path);
    assert!(error.contains("broken.level is not valid JSON"), "{error}");
    assert!(error.contains("line 1"), "{error}");
}

#[test]
fn damaged_copies_of_a_level_never_crash_the_reader() {
    let valid = br#"{"version":"2.2","objects":[{"id":"sun","name":"Sun","object_type":"Empty","parent":null,"children":["a"],"transform":{"position":[0,0,0],"rotation":[0,0,0],"scale":[1,1,1]},"components":[{"class_name":"LightComponent","data":{"intensity":2.5}}]},{"id":"a","name":"A","parent":"sun"}],"environment":{"sky":true}}"#;
    let (_folder, path) = level_of(valid);
    assert!(read_every_way(&path));
    let mut damaged = pulsar_fuzz::json(valid);
    damaged.extend(pulsar_fuzz::bytes(valid, 200));
    pulsar_fuzz::survives(&damaged, |bytes| {
        std::fs::write(&path, bytes).unwrap();
        read_every_way(&path);
    });
}
