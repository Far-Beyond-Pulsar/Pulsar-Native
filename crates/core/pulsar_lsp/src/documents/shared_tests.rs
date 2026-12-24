//! One document in several editors, each with a buffer and a version count of
//! its own.

use std::path::Path;

use serde_json::{json, Value};

use super::{Documents, Notifications};

const PATH: &str = "/p/shared.rs";

/// A document the server knows (at version 1) that `editors` have open.
fn open_in(editors: usize) -> Documents {
    let mut docs = Documents::default();
    for _ in 0..editors {
        docs.open(Path::new(PATH), "text", "lang", true);
    }
    docs
}

fn an_edit() -> Vec<Value> {
    vec![json!({ "text": "x" })]
}

/// The version of the one `didChange` in `sent`.
fn version_of(sent: &Notifications) -> i64 {
    assert_eq!(sent.0.len(), 1, "one notification: {sent:?}");
    let (method, params) = &sent.0[0];
    assert_eq!(*method, "textDocument/didChange");
    params["textDocument"]["version"]
        .as_i64()
        .expect("a version")
}

#[test]
fn an_incremental_change_is_refused_while_two_editors_hold_the_document() {
    let path = Path::new(PATH);
    let mut docs = open_in(1);
    assert!(docs.change_incremental(path, 2, an_edit()).is_some());

    docs.open(path, "text", "lang", true);
    assert_eq!(docs.change_incremental(path, 50, an_edit()), None);
    // The refused change left the version at 2, so the next one is 3.
    assert_eq!(version_of(&docs.change_full(path, "full", 1)), 3);
    assert_eq!(
        docs.change_incremental(path, 51, an_edit()),
        None,
        "full text from one editor says nothing of the other's buffer"
    );
}

#[test]
fn full_text_from_two_editors_is_sent_with_rising_versions() {
    let path = Path::new(PATH);
    let mut docs = open_in(2);
    // Each editor's own count, in the order the changes arrive.
    let sent: Vec<i64> = [("a", 2), ("b", 2), ("a", 3), ("a", 10), ("b", 3)]
        .into_iter()
        .map(|(text, version)| {
            let sent = docs.change_full(path, text, version);
            assert_eq!(sent.0[0].1["contentChanges"], json!([{ "text": text }]));
            version_of(&sent)
        })
        .collect();
    assert_eq!(sent, [2, 3, 4, 10, 11]);
}

#[test]
fn the_editor_left_alone_sends_its_text_once_and_is_incremental_again() {
    let path = Path::new(PATH);
    let mut docs = open_in(2);
    assert_eq!(version_of(&docs.change_full(path, "theirs", 5)), 5);
    assert!(docs.close(path).0.is_empty(), "one editor still has it");
    assert_eq!(
        docs.change_incremental(path, 2, an_edit()),
        None,
        "the server may still have the closed editor's text"
    );
    assert_eq!(version_of(&docs.change_full(path, "mine", 2)), 6);
    let sent = docs
        .change_incremental(path, 3, an_edit())
        .expect("the server has this editor's text");
    assert_eq!(version_of(&sent), 7);
}
