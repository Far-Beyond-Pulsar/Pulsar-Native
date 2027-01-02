// Explicit imports: `gpui::*` has its own `test` macro, which shadows the
// built-in `#[test]` attribute.
use super::{list, references, steps};
use plugin_editor_api::{FileStructure, FileTypeDefinition, FileTypeId};
use serde_json::{json, Value};
use std::path::Path;

const ROCK_ID: &str = "11111111-1111-4111-8111-111111111111";

fn write(root: &Path, relative: &str, text: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn file_type(id: &str, extension: &str, structure: FileStructure) -> FileTypeDefinition {
    FileTypeDefinition {
        id: FileTypeId::new(id),
        extension: extension.into(),
        display_name: id.into(),
        icon: ui::IconName::Cube,
        color: gpui::Hsla::default(),
        structure,
        default_content: Value::Null,
        categories: Vec::new(),
        creation_directory: None,
        cook: plugin_editor_api::copy_file_for_cook,
    }
}

fn types() -> Vec<FileTypeDefinition> {
    let folder = FileStructure::FolderBased {
        marker_file: "kit.json".into(),
        template_structure: Vec::new(),
    };
    vec![
        file_type("thing", "thing", FileStructure::Standalone),
        file_type("kit", "kit", folder),
    ]
}

fn project() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "assets/things/Rock.thing",
        &format!(r#"{{"id":"{ROCK_ID}"}}"#),
    );
    write(root, "assets/things/tree.thing", "{}");
    write(root, "assets/kits/Box/kit.json", "{}");
    write(root, "assets/kits/Box/part.thing", "{}");
    write(root, "assets/.secret.thing", "{}");
    write(
        root,
        "maps/one.level",
        &format!(r#"{{"objects":[{{"thing":"{ROCK_ID}"}}]}}"#),
    );
    write(root, "maps/two.level", r#"{"thing":"things/Rock.thing"}"#);
    dir
}

fn paths(answer: &Value) -> Vec<&str> {
    answer["assets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|asset| asset["path"].as_str().unwrap())
        .collect()
}

fn listed(root: &Path, arguments: Value) -> Value {
    list(root, &types(), &arguments).unwrap()
}

#[test]
fn assets_are_listed_as_the_drawer_shows_them() {
    let dir = project();
    let all = listed(dir.path(), json!({}));
    // The folder asset is one item; hidden files and plain folders are none.
    assert_eq!(
        paths(&all),
        [
            "assets/kits/Box",
            "assets/things/Rock.thing",
            "assets/things/tree.thing",
            "maps/one.level",
            "maps/two.level",
        ]
    );
    assert_eq!(all["total"], 5);
    assert_eq!(all["assets"][0]["type"], "kit");
    assert_eq!(all["assets"][0]["folder_asset"], true);
    assert!(all.get("next_offset").is_none());
}

#[test]
fn a_search_filters_and_pages() {
    let dir = project();
    let root = dir.path();
    let by_name = listed(root, json!({"name": "rOcK"}));
    assert_eq!(paths(&by_name), ["assets/things/Rock.thing"]);
    let by_type = listed(root, json!({"type": "thing", "limit": 1}));
    assert_eq!(paths(&by_type), ["assets/things/Rock.thing"]);
    assert_eq!(
        (&by_type["total"], &by_type["next_offset"]),
        (&json!(2), &json!(1))
    );
    let rest = listed(root, json!({"type": "thing", "offset": 1}));
    assert_eq!(paths(&rest), ["assets/things/tree.thing"]);
    let by_folder = listed(root, json!({"folder": "maps", "extension": ".LEVEL"}));
    assert_eq!(paths(&by_folder), ["maps/one.level", "maps/two.level"]);
    // A folder asset is opened by naming it.
    let inside = listed(root, json!({"folder": "assets/kits/Box"}));
    assert_eq!(
        paths(&inside),
        ["assets/kits/Box/kit.json", "assets/kits/Box/part.thing"]
    );
}

#[test]
fn a_listing_refuses_what_it_cannot_answer() {
    let dir = project();
    let root = dir.path();
    let refused = |arguments: Value| list(root, &types(), &arguments).unwrap_err();
    assert!(refused(json!({"folder": "../elsewhere"})).contains("outside"));
    assert!(refused(json!({"folder": "maps/one.level"})).contains("not a folder"));
    assert!(refused(json!({"type": "nothing"})).contains("kit, thing"));
    for limit in [json!(0), json!(-1), json!("5")] {
        assert!(refused(json!({ "limit": limit })).contains("at least 1"));
    }
}

#[test]
fn what_uses_an_asset_is_found() {
    let dir = project();
    let root = dir.path();
    let found = references(root, &json!({"path": "assets/things/Rock.thing"})).unwrap();
    assert_eq!(
        found["used_by"],
        json!({"total": 2, "paths": ["maps/one.level", "maps/two.level"]})
    );
    assert_eq!(found["uses"]["total"], 0);
    assert!(found.get("next_offset").is_none());

    let first = references(
        root,
        &json!({"path": "assets/things/Rock.thing", "limit": 1}),
    )
    .unwrap();
    assert_eq!(first["used_by"]["paths"], json!(["maps/one.level"]));
    assert_eq!(first["next_offset"], 1);

    let uses = references(root, &json!({"path": "maps/two.level"})).unwrap();
    assert_eq!(uses["uses"]["paths"], json!(["assets/things/Rock.thing"]));
}

#[test]
fn a_search_for_uses_refuses_a_bad_path() {
    let dir = project();
    let root = dir.path();
    let refused = |path: &str| references(root, &json!({ "path": path })).unwrap_err();
    assert!(refused("assets/none.thing").contains("does not exist"));
    assert!(refused("../elsewhere").contains("outside"));
    assert!(refused(".").contains("project itself"));
    assert!(references(root, &json!({})).unwrap_err().contains("path"));
    let none = json!({"path": "maps/two.level", "limit": 0});
    assert!(references(root, &none).unwrap_err().contains("at least 1"));
}

#[test]
fn the_steps_of_a_path_start_below_the_folder() {
    let below: Vec<_> = steps("a", "a/b/c").collect();
    assert_eq!(below, [("a/b", "b"), ("a/b/c", "c")]);
    assert_eq!(steps("", "x").collect::<Vec<_>>(), [("x", "x")]);
}
