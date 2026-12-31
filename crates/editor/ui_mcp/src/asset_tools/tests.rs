//! The tools with a format of their own, `.recipe`: a title, a number of
//! servings and steps. It keeps fields it does not know at the top, and drops
//! those of a step, as formats do that forget them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use engine_fs::virtual_fs;
use gpui::{App, AppContext as _, Context, TestAppContext};
use plugin_editor_api::{
    AssetCompanions, AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset,
    CompanionFile, EditsAsset, OpenAssetState, ProblemLevel, track_asset,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{MAX_CONTENT, ReadArgs, WriteArgs, describe, fields, read, store, target, write};

#[derive(Deserialize, Serialize)]
struct Recipe {
    #[serde(default)]
    title: String,
    #[serde(default = "two", skip_serializing_if = "is_two")]
    servings: u32,
    #[serde(default)]
    steps: Vec<Step>,
    /// In degrees.
    #[serde(default, skip_serializing_if = "is_cold")]
    warmth: f32,
    #[serde(flatten)]
    extra: Map<String, Value>,
}

#[derive(Deserialize, Serialize)]
struct Step {
    #[serde(alias = "text")]
    say: String,
}

fn two() -> u32 {
    2
}

fn is_two(servings: &u32) -> bool {
    *servings == 2
}

fn is_cold(warmth: &f32) -> bool {
    *warmth == 0.0
}

fn check(_: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let text = if text.trim().is_empty() { "{}" } else { text };
    // As formats do that take a number too large for the field, which is then
    // infinite and saved as null.
    let given: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let recipe: Recipe = serde_json::from_value(given).map_err(|error| error.to_string())?;
    let mut problems = Vec::new();
    let mut found = |level, at: &str, message: &str| {
        problems.push(AssetProblem {
            level,
            at: at.to_owned(),
            message: message.to_owned(),
        });
    };
    if recipe.servings == 0 {
        found(ProblemLevel::Error, "/servings", "feeds nobody");
    }
    if recipe.title.is_empty() {
        found(ProblemLevel::Warning, "/title", "has no title");
    }
    Ok(CheckedAsset {
        text: serde_json::to_string_pretty(&recipe).unwrap(),
        problems,
    })
}

fn layout() -> String {
    r#"{"example":{"title":"Tea","steps":[{"say":"Boil the kettle"}]}}"#.to_owned()
}

const fn format(extension: &'static str, editor: Option<AssetEditor>) -> AssetFormat {
    AssetFormat {
        origin: pulsar_plugins::engine_origin!(),
        extension,
        title: "Recipe",
        summary: "What to do in a kitchen.",
        describe: layout,
        check,
        editor,
    }
}

/// Without an editor, so that no test but the one with a window needs one.
static CLOSED: AssetFormat = format("recipe", None);
static LONGER: AssetFormat = format("big.recipe", None);
static OPEN: AssetFormat = format("recipe", Some(AssetEditor::of::<RecipeEditor>()));

const TEA: &str = r#"{"title":"Tea","steps":[{"say":"Boil the kettle"}],"from_later":7}"#;

fn project(text: &str) -> (tempfile::TempDir, PathBuf) {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("tea.recipe");
    virtual_fs::write_file(&path, text.as_bytes()).unwrap();
    (project, path)
}

fn read_args(path: &str, at: &str) -> ReadArgs {
    ReadArgs {
        path: path.to_owned(),
        at: at.to_owned(),
        from: 0,
        whole: false,
    }
}

fn write_args(content: Value, revision: &str) -> WriteArgs {
    WriteArgs {
        path: "tea.recipe".to_owned(),
        content: Some(content),
        at: String::new(),
        parts: Vec::new(),
        revision: Some(revision.to_owned()),
        check_only: false,
    }
}

fn on_disk(path: &Path) -> Value {
    serde_json::from_str(&virtual_fs::read_to_string(path).unwrap()).unwrap()
}

#[test]
fn a_closed_file_is_read_and_replaced_and_keeps_what_this_build_does_not_know() {
    let (project, path) = project(TEA);
    let held = read(project.path(), &[&CLOSED], &read_args("tea.recipe", "")).unwrap();
    assert_eq!(held["content"], on_disk(&path));
    assert_eq!(
        (&held["works"], &held["open_in_editor"]),
        (&json!(true), &json!(false))
    );

    let mut content = held["content"].clone();
    content["steps"][0]["say"] = json!("Fill and boil the kettle");
    let args = write_args(content.clone(), held["revision"].as_str().unwrap());
    let told = write(project.path(), &[&CLOSED], args).unwrap();
    assert_eq!(told["written"], true, "{told}");
    assert_eq!(on_disk(&path), content);
    assert_eq!(on_disk(&path)["from_later"], 7);

    // The revision it gave is the one to go on with, by a full path too.
    let mut args = write_args(json!("Green tea"), told["revision"].as_str().unwrap());
    args.path = path.to_string_lossy().into_owned();
    args.at = "/title".to_owned();
    let told = write(project.path(), &[&CLOSED], args).unwrap();
    assert_eq!(told["written"], true, "{told}");
    content["title"] = json!("Green tea");
    assert_eq!(on_disk(&path), content);
}

#[test]
fn what_cannot_be_written_says_why_and_leaves_the_file_alone() {
    let (project, path) = project(TEA);
    let now = store::revision(TEA);
    let try_to = |args: WriteArgs| match write(project.path(), &[&CLOSED], args) {
        Ok(told) => {
            assert_eq!(told["written"], false, "{told}");
            told.to_string()
        }
        Err(why) => {
            assert!(why.contains("Nothing was written"), "{why}");
            why
        }
    };
    let refused = [
        (write_args(json!({ "servings": 0 }), &now), "feeds nobody"),
        (
            write_args(json!({ "servings": "many" }), &now),
            "invalid type",
        ),
        (
            write_args(json!({ "steps": [{ "say": "Pour", "minuts": 3 }] }), &now),
            "/steps/0/minuts",
        ),
        (
            write_args(json!({ "title": "Tea" }), "0"),
            "has changed since",
        ),
        (
            write_args(serde_json::from_str(TEA).unwrap(), &now),
            "already holds",
        ),
        (
            WriteArgs {
                revision: None,
                ..write_args(json!({}), "")
            },
            "`revision` is required",
        ),
        (
            WriteArgs {
                check_only: true,
                ..write_args(json!({ "title": "Tea" }), "")
            },
            "only checked",
        ),
        (
            WriteArgs {
                path: "coffee.recipe".to_owned(),
                ..write_args(json!({}), &now)
            },
            "create_file_of_type",
        ),
    ];
    for (args, why) in refused {
        let told = try_to(args);
        assert!(told.contains(why), "`{why}` is not in: {told}");
        assert_eq!(virtual_fs::read_to_string(&path).unwrap(), TEA);
    }
    let coffee = project.path().join("coffee.recipe");
    assert!(!virtual_fs::exists(&coffee).unwrap());
}

#[test]
fn empty_contents_do_not_clear_a_file_that_holds_something() {
    let empty = [json!(""), json!(" "), json!(null), json!({}), json!([])];
    let (project, path) = project(TEA);
    for (content, check_only) in empty.iter().flat_map(|e| [(e, false), (e, true)]) {
        let args = WriteArgs {
            check_only,
            ..write_args(content.clone(), &store::revision(TEA))
        };
        let told = write(project.path(), &[&CLOSED], args).unwrap();
        assert_eq!(told["written"], false, "{content}: {told}");
        let why = told["why"].as_str().unwrap();
        assert!(why.contains("lose everything"), "{content}: {why}");
        assert_eq!(virtual_fs::read_to_string(&path).unwrap(), TEA);
    }
    // One part may be empty.
    let mut args = write_args(json!(null), &store::revision(TEA));
    args.at = "/from_later".to_owned();
    let told = write(project.path(), &[&CLOSED], args).unwrap();
    assert_eq!(told["written"], true, "{told}");
    assert_eq!(on_disk(&path)["from_later"], json!(null));
}

#[test]
fn a_file_that_says_no_more_than_an_empty_one_can_be_written_empty() {
    for held in ["", "null", "{}", r#"{ "servings": 2 }"#] {
        for content in [json!(""), json!(null), json!({})] {
            let (project, path) = project(held);
            let args = write_args(content.clone(), &store::revision(held));
            let told = write(project.path(), &[&CLOSED], args).unwrap();
            assert_eq!(told["written"], true, "`{held}`, {content}: {told}");
            assert_eq!(on_disk(&path), json!({ "title": "", "steps": [] }));
        }
    }
}

/// Gives a file without an id a new one, whatever the file on disk has.
fn check_that_names(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let text = if text == "null" { "" } else { text };
    let checked = check(file, text)?;
    let mut recipe: Recipe = serde_json::from_str(&checked.text).unwrap();
    let id = recipe.extra.entry("id");
    id.or_insert_with(|| json!(format!("made up {}", NEXT.fetch_add(1, Ordering::Relaxed))));
    Ok(CheckedAsset {
        text: serde_json::to_string_pretty(&recipe).unwrap(),
        ..checked
    })
}

static NAMES: AssetFormat = AssetFormat {
    check: check_that_names,
    ..format("recipe", None)
};

#[test]
fn empty_contents_do_not_give_a_file_another_id() {
    let held = r#"{ "id": "mine", "title": "", "steps": [] }"#;
    let (project, path) = project(held);
    for content in [json!(""), json!(null), json!({})] {
        let args = write_args(content.clone(), &store::revision(held));
        let told = write(project.path(), &[&NAMES], args).unwrap();
        assert_eq!(told["written"], false, "{content}: {told}");
        assert_eq!(virtual_fs::read_to_string(&path).unwrap(), held);
    }
}

#[test]
fn a_new_file_has_no_id_until_it_is_written() {
    for new in ["", "null"] {
        let (project, path) = project(new);
        let read = || read(project.path(), &[&NAMES], &read_args("tea.recipe", "")).unwrap();
        let held = read();
        assert_eq!(held["content"], json!({ "title": "", "steps": [] }));

        let mut args = write_args(json!("Tea"), held["revision"].as_str().unwrap());
        args.at = "/title".to_owned();
        let told = write(project.path(), &[&NAMES], args).unwrap();
        assert_eq!(told["written"], true, "{told}");
        let id = on_disk(&path)["id"].clone();
        assert!(id.is_string(), "{id}");
        assert_eq!(read()["content"]["id"], id);

        // An empty write gives a new file its first id too.
        let (project, path) = self::project(new);
        let args = write_args(json!({}), &store::revision(new));
        let told = write(project.path(), &[&NAMES], args).unwrap();
        assert_eq!(told["written"], true, "{told}");
        assert!(on_disk(&path)["id"].is_string());
    }
}

#[test]
fn an_empty_new_file_reads_as_what_it_stands_for() {
    for text in ["", "null"] {
        let (project, _path) = project(text);
        let held = read(project.path(), &[&CLOSED], &read_args("tea.recipe", ""));
        // The format takes an empty text, and refuses the word.
        match (text, held) {
            ("", Ok(held)) => assert_eq!(held["content"]["title"], "", "{held}"),
            (_, Ok(held)) => assert_eq!(held["works"], false, "{held}"),
            (_, Err(why)) => panic!("{why}"),
        }
    }
}

#[test]
fn a_path_stays_inside_the_project_and_the_longest_extension_wins() {
    let (project, path) = project(TEA);
    let formats = [&CLOSED, &LONGER];
    let find = |given: &str| target::find(project.path(), &formats, given);

    let (format, file) = find("a/./b.big.recipe").unwrap();
    assert_eq!(
        (format.extension, &*file.relative),
        ("big.recipe", "a/b.big.recipe")
    );
    assert_eq!(find("TEA.Recipe").unwrap().0.extension, "recipe");
    assert_eq!(
        find(&path.to_string_lossy()).unwrap().1.relative,
        "tea.recipe"
    );

    let beside = project.path().with_extension("recipe");
    for outside in [
        "../tea.recipe",
        "a/../../tea.recipe",
        "",
        "C:tea.recipe",
        "tea.txt:x.recipe",
        &*beside.to_string_lossy(),
    ] {
        assert!(find(outside).is_err(), "`{outside}` was taken");
    }
    // Not of a type, though its whole name is one's extension.
    assert!(find(".recipe").is_err());
    let why = find("tea.txt").err().unwrap();
    assert!(why.contains("recipe"), "{why}");
}

#[cfg(unix)]
#[test]
fn a_link_out_of_the_project_is_not_followed() {
    let (project, _) = project(TEA);
    let (_elsewhere, target) = self::project(TEA);
    std::os::unix::fs::symlink(target, project.path().join("link.recipe")).unwrap();
    assert!(target::find(project.path(), &[&CLOSED], "link.recipe").is_err());
}

#[test]
fn a_field_is_lost_only_when_nothing_reads_it() {
    let file = AssetFile {
        project: PathBuf::new(),
        path: PathBuf::new(),
        relative: String::new(),
    };
    let run = |given: &Value| -> Option<Value> {
        serde_json::from_str(&check(&file, &given.to_string()).ok()?.text).ok()
    };
    let lost = |given: Value| {
        let lost = fields::lost_fields(&given, &run(&given).unwrap(), run).unwrap();
        assert!(lost.lists.is_empty(), "{lost:?}");
        lost.fields
    };

    // A default that is left out, and an old name.
    let known = json!({ "servings": 2, "steps": [{ "text": "Pour" }] });
    assert!(lost(known).is_empty());
    // Kept, though this build does not know it.
    assert!(lost(json!({ "from_later": [1] })).is_empty());
    let typed = json!({ "servings": 2, "steps": [{ "say": "Pour" }, { "say": "Stir", "a/b": 1 }] });
    assert_eq!(lost(typed), ["/steps/1/a~1b"]);
}

/// Items whose variant is named by `form`: only a round one has a `size`, which
/// is left out when it is 1.
#[test]
fn a_field_that_one_variant_knows_is_lost_from_another() {
    let run = |given: &Value| -> Option<Value> {
        let mut kept = given.clone();
        for item in kept["items"].as_array_mut()? {
            let is_round = item["form"] == "round";
            let size = item.as_object_mut()?.remove("size");
            if let (true, Some(size)) = (is_round, size)
                && size.as_f64()? != 1.0
            {
                item["size"] = size;
            }
        }
        Some(kept)
    };
    let given = json!({ "items": [
        { "form": "round", "size": 1 }, { "form": "flat", "size": 1 }, { "form": "round", "size": 1 }
    ] });
    let kept = run(&given).unwrap();
    let lost = fields::lost_fields(&given, &kept, run).unwrap();
    assert_eq!(lost.fields, ["/items/1/size"]);
    // Out of time, it is not taken for known.
    assert!(fields::lost_within(Duration::ZERO, &given, &kept, run).is_err());
}

/// As a recorded movement that was saved in an older layout: `keys` become `packed`.
#[test]
fn alike_lists_are_tried_in_one_check_and_an_unknown_one_is_still_found() {
    let checks = std::cell::Cell::new(0);
    let run = |given: &Value| -> Option<Value> {
        checks.set(checks.get() + 1);
        let mut kept = given.clone();
        for track in kept["tracks"].as_array_mut()? {
            let track = track.as_object_mut()?;
            let Some(keys) = track.remove("keys") else {
                continue;
            };
            // This one does not know its keys.
            if track["bone"] != "tail" {
                let packed = format!("{:?}", keys.as_array()?);
                track.insert("packed".to_owned(), json!(packed));
            }
        }
        Some(kept)
    };
    let tracks: Vec<_> = (0..60)
        .map(|n| json!({ "bone": format!("bone {n}"), "keys": [n, 1] }))
        .collect();
    let mut given = json!({ "tracks": tracks });
    let lost = |given: &Value| {
        let kept = run(given).unwrap();
        checks.set(0);
        fields::lost_fields(given, &kept, run).unwrap()
    };
    assert_eq!(lost(&given), fields::Lost::default());
    assert!(checks.get() < 5, "{} checks", checks.get());

    given["tracks"][7]["bone"] = json!("tail");
    assert_eq!(lost(&given).fields, ["/tracks/7/keys"]);
}

/// `tags` drops those it does not know and is left out when it is empty, `gears`
/// when it holds its default.
#[test]
fn a_list_that_is_left_out_lost_its_items_unless_it_holds_a_default() {
    let run = |given: &Value| -> Option<Value> {
        let mut kept = given.clone();
        let fields = kept.as_object_mut()?;
        if let Some(tags) = fields.remove("tags") {
            let mut tags = tags.as_array()?.clone();
            tags.retain(|tag| tag == "known");
            if !tags.is_empty() {
                fields.insert("tags".to_owned(), Value::Array(tags));
            }
        }
        if let Some(gears) = fields.remove("gears")
            && *gears.as_array()? != [json!(1)]
        {
            fields.insert("gears".to_owned(), gears);
        }
        Some(kept)
    };
    let lost = |given: Value| {
        let lost = fields::lost_fields(&given, &run(&given).unwrap(), run).unwrap();
        assert!(lost.fields.is_empty(), "{lost:?}");
        let lists = lost.lists.iter();
        lists.map(ToString::to_string).collect::<Vec<_>>()
    };
    let dropped = lost(json!({ "tags": ["a", "b"], "gears": [1] }));
    assert_eq!(dropped, ["`/tags` from 2 to 0 items"]);
    assert!(lost(json!({ "tags": [], "gears": [1] })).is_empty());
}

#[test]
fn what_is_made_up_anew_is_no_difference() {
    let held = json!({ "id": "a", "steps": [1] });
    let made = |id: &str, steps: Value| json!({ "id": id, "steps": steps });
    let same = fields::is_same_but_made_up;
    assert!(same(&held, &made("b", json!([1])), &made("c", json!([1]))));
    // The file has an id, and it is another one.
    assert!(!same(&held, &made("b", json!([1])), &made("b", json!([1]))));
    assert!(!same(&held, &made("b", json!([2])), &made("c", json!([2]))));
    assert!(!same(&held, &made("b", json!([])), &made("c", json!([]))));
}

/// Saves what it cannot read.
fn check_that_breaks(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let checked = check(file, text)?;
    Ok(CheckedAsset {
        text: r#"{"servings":"many"}"#.to_owned(),
        ..checked
    })
}

static BREAKS: AssetFormat = AssetFormat {
    check: check_that_breaks,
    ..format("recipe", None)
};

#[test]
fn what_could_not_be_read_back_is_not_written() {
    let (project, path) = project(TEA);
    let try_to = |format: &'static AssetFormat, content: Value| {
        let told = write(
            project.path(),
            &[format],
            write_args(content, &store::revision(TEA)),
        )
        .unwrap();
        assert_eq!(told["written"], false, "{told}");
        assert_eq!(virtual_fs::read_to_string(&path).unwrap(), TEA);
        told["why"].as_str().unwrap().to_owned()
    };
    let why = try_to(&CLOSED, json!({ "warmth": 1e300 }));
    assert!(
        why.contains("too large") && why.contains("/warmth"),
        "{why}"
    );
    let why = try_to(&BREAKS, json!({ "title": "Tea" }));
    assert!(why.contains("as it would save it"), "{why}");
}

#[test]
fn a_write_that_does_not_end_is_not_waited_for() {
    let (_sent, done) = futures::channel::oneshot::channel();
    let why = store::written(done, String::new(), Duration::from_millis(20)).unwrap_err();
    assert!(why.contains("may still finish"), "{why}");
}

/// Drops the steps that say `skip`, without a word.
fn check_that_drops(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let checked = check(file, text)?;
    let mut recipe: Recipe = serde_json::from_str(&checked.text).unwrap();
    recipe.steps.retain(|step| step.say != "skip");
    Ok(CheckedAsset {
        text: serde_json::to_string_pretty(&recipe).unwrap(),
        ..checked
    })
}

static DROPS: AssetFormat = AssetFormat {
    check: check_that_drops,
    ..format("recipe", None)
};

#[test]
fn a_write_that_would_drop_an_item_of_a_list_is_refused() {
    let (project, path) = project(TEA);
    let write_steps = |steps: [&str; 3]| {
        let steps = steps.map(|say| json!({ "say": say }));
        let args = write_args(json!({ "steps": steps }), &store::revision(TEA));
        write(project.path(), &[&DROPS], args).unwrap()
    };
    // From the middle, where the items after it move up, and the last one.
    for steps in [["Boil", "skip", "Pour"], ["Boil", "Pour", "skip"]] {
        let told = write_steps(steps);
        assert_eq!(told["written"], false, "{told}");
        let why = told["why"].as_str().unwrap();
        assert!(why.contains("`/steps` from 3 to 2 items"), "{why}");
        assert_eq!(virtual_fs::read_to_string(&path).unwrap(), TEA);
    }
    let told = write_steps(["Boil", "Pour", "Stir"]);
    assert_eq!(told["written"], true, "{told}");
}

/// A recipe with a card beside it, which holds its title. A title that starts
/// with a `/` names the card instead.
static CARDED: AssetFormat = format("carded.recipe", None);

fn card(at: &AssetFile, text: &str) -> Result<Vec<CompanionFile>, String> {
    let recipe: Recipe = serde_json::from_str(text).unwrap();
    if recipe.title.is_empty() {
        return Err("a card needs a title".to_owned());
    }
    let stem = at.path.file_name().unwrap().to_string_lossy();
    let name = match recipe.title.strip_prefix('/') {
        Some(name) => name.to_owned(),
        None => stem.replace(".carded.recipe", ".card"),
    };
    Ok(vec![CompanionFile {
        name,
        contents: recipe.title.into_bytes(),
    }])
}

pulsar_plugins::inventory::submit! {
    AssetCompanions {
        origin: pulsar_plugins::engine_origin!(),
        extension: "carded.recipe",
        files: card,
    }
}

#[test]
fn what_goes_with_a_file_is_written_with_it_or_neither_is() {
    let project = tempfile::tempdir().unwrap();
    let path = project.path().join("tea.carded.recipe");
    let beside = project.path().join("tea.card");
    virtual_fs::write_file(&path, TEA.as_bytes()).unwrap();
    let write_title = |title: &str| {
        let held = virtual_fs::read_to_string(&path).unwrap();
        let mut args = write_args(json!({ "title": title }), &store::revision(&held));
        args.path = "tea.carded.recipe".to_owned();
        write(project.path(), &[&CLOSED, &CARDED], args)
    };

    let told = write_title("Chai").unwrap();
    assert_eq!(told["also_wrote"], json!(["tea.card"]), "{told}");
    assert_eq!(on_disk(&path)["title"], "Chai");
    assert_eq!(virtual_fs::read_to_string(&beside).unwrap(), "Chai");

    // Neither for want of a title, nor for a name that is no place beside it.
    for title in ["", "/../out.card", "/a/b.card", "/tea.carded.recipe", "/"] {
        let why = write_title(title).unwrap_err();
        assert!(why.contains("Nothing was written"), "`{title}`: {why}");
        assert_eq!(on_disk(&path)["title"], "Chai");
        assert_eq!(virtual_fs::read_to_string(&beside).unwrap(), "Chai");
    }

    // The same contents again are written only when the card is not theirs.
    assert_eq!(write_title("Chai").unwrap()["written"], false);
    virtual_fs::write_file(&beside, b"Coffee").unwrap();
    assert_eq!(write_title("Chai").unwrap()["written"], true);
    assert_eq!(virtual_fs::read_to_string(&beside).unwrap(), "Chai");
}

/// Cups joined by `pipes`. Which pipes go `into` a cup and `out` of it is made
/// anew from those; an empty `out` is left out.
fn check_pipes(_: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let mut file: Value = serde_json::from_str(text).map_err(|error| error.to_string())?;
    let pipes = file["pipes"].as_array().ok_or("no pipes")?.clone();
    for cup in file["cups"].as_array_mut().ok_or("no cups")? {
        let at_end = |end: &str| -> Vec<Value> {
            let pipes = pipes.iter().filter(|pipe| pipe[end] == cup["id"]);
            pipes.map(|pipe| pipe["id"].clone()).collect()
        };
        let (into, out) = (at_end("to"), at_end("from"));
        if cup.get("out").is_some_and(|out| !out.is_array()) {
            return Err("`out` is no list".to_owned());
        }
        cup["into"] = json!(into);
        cup["out"] = json!(out);
        if out.is_empty() {
            cup.as_object_mut().unwrap().remove("out");
        }
    }
    Ok(CheckedAsset {
        text: file.to_string(),
        problems: Vec::new(),
    })
}

static PIPES: AssetFormat = AssetFormat {
    check: check_pipes,
    ..format("recipe", None)
};

fn cups() -> Value {
    json!({
        "pipes": [
            { "id": "a", "from": "x", "to": "y" },
            { "id": "b", "from": "x", "to": "y" },
            { "id": "c", "from": "z", "to": "y" },
        ],
        "cups": [
            { "id": "w", "into": [] },
            { "id": "x", "into": [], "out": ["a", "b"] },
            { "id": "y", "into": ["a", "b", "c"] },
            { "id": "z", "into": [], "out": ["c"] },
        ]
    })
}

#[test]
fn a_list_made_from_other_parts_follows_them_and_is_named() {
    let held = cups().to_string();
    let (project, path) = project(&held);
    // The pipes a and c go, and so does the first cup: the others move up.
    let parts = json!([
        { "at": "/pipes/2", "remove": true },
        { "at": "/pipes/0", "remove": true },
        { "at": "/cups/0", "remove": true },
    ]);
    let args = |check_only: bool| -> WriteArgs {
        let args = json!({
            "path": "tea.recipe", "parts": parts, "revision": store::revision(&held),
            "check_only": check_only,
        });
        super::parse(&args.to_string()).unwrap()
    };
    let followed = json!([
        { "at": "/cups/0/out", "from": 2, "to": 1 },
        { "at": "/cups/1/into", "from": 3, "to": 1 },
        { "at": "/cups/2/out", "from": 1, "to": 0 },
    ]);
    let told = write(project.path(), &[&PIPES], args(true)).unwrap();
    assert_eq!(told["followed"], followed, "{told}");
    let told = write(project.path(), &[&PIPES], args(false)).unwrap();
    assert_eq!(told["written"], true, "{told}");
    assert_eq!(told["followed"], followed, "{told}");
    let expected = json!([
        { "id": "x", "into": [], "out": ["b"] },
        { "id": "y", "into": ["b"] },
        { "id": "z", "into": [] },
    ]);
    assert_eq!(on_disk(&path)["cups"], expected);
}

#[test]
fn a_list_with_an_item_that_was_not_known_or_not_there_does_not_follow() {
    let mut unknown = cups();
    unknown["cups"][2]["into"][1] = json!("ghost");
    let mut unknown_and_more = cups();
    let into = unknown_and_more["cups"][2]["into"].as_array_mut().unwrap();
    into.push(json!("ghost"));
    let another_cup = json!({ "id": "new", "into": ["a"] });
    for (held, part) in [
        // Untouched, and not kept as it is though it is as long.
        (unknown, json!({ "at": "/pipes/0", "remove": true })),
        (
            unknown_and_more,
            json!({ "at": "/pipes/0", "remove": true }),
        ),
        // Changed by the caller.
        (
            cups(),
            json!({ "at": "/cups/2/into/-", "content": "ghost" }),
        ),
        (cups(), json!({ "at": "/cups/-", "content": another_cup })),
    ] {
        let held = held.to_string();
        let (project, path) = project(&held);
        let args = json!({
            "path": "tea.recipe", "parts": [part], "revision": store::revision(&held),
        });
        let args = super::parse(&args.to_string()).unwrap();
        let told = write(project.path(), &[&PIPES], args).unwrap();
        assert_eq!(told["written"], false, "{part}: {told}");
        let why = told["why"].as_str().unwrap();
        assert!(why.contains("would drop items"), "{part}: {why}");
        assert_eq!(virtual_fs::read_to_string(&path).unwrap(), held);
    }
}

#[test]
fn a_shorter_list_is_found_wherever_it_is_and_a_longer_one_is_fine() {
    let given = json!({ "a/b": [{ "c": [1, 2] }, { "c": [] }], "d": [1] });
    let kept = json!({ "a/b": [{ "c": [1] }, { "c": [3] }], "d": [1, 2] });
    let found = fields::shortened(&given, &kept);
    let told: Vec<_> = found.iter().map(ToString::to_string).collect();
    assert_eq!(told, ["`/a~1b/0/c` from 2 to 1 items"]);
}

#[test]
fn a_large_file_is_abridged_and_its_parts_are_read_by_pointer() {
    let steps: Vec<_> = (0..5000)
        .map(|n| json!({ "say": format!("Step {n}, stir well") }))
        .collect();
    let (project, _) = project(&json!({ "title": "Stew", "steps": steps }).to_string());
    let read = |at| read(project.path(), &[&CLOSED], &read_args("tea.recipe", at)).unwrap();

    let whole = read("");
    assert_eq!(whole["content"]["title"], "Stew");
    let marker = whole["content"]["steps"].as_str().unwrap();
    assert!(
        marker.contains("5000 items") && marker.contains("/steps"),
        "{marker}"
    );
    assert!(whole["abridged"].is_string());

    // Written back, that text would replace the steps.
    let args = write_args(
        whole["content"].clone(),
        whole["revision"].as_str().unwrap(),
    );
    let told = write(project.path(), &[&CLOSED], args).unwrap();
    assert_eq!(told["written"], false, "{told}");
    assert!(told["why"].as_str().unwrap().contains("left out"), "{told}");

    let step = read("/steps/4999");
    assert_eq!(step["content"]["say"], "Step 4999, stir well");
    assert!(step["abridged"].is_null());
}

#[test]
fn a_long_list_is_read_on_from_an_item() {
    let list: Vec<_> = (0..5000).map(|n| json!({ "say": n })).collect();
    let list = Value::Array(list);
    let mut next = 0;
    let mut seen = 0;
    while next < 5000 {
        let page = fields::show(&list, "/steps", next, 1000).unwrap();
        assert!(page.to_string().len() < 1500, "{page}");
        let page = page.as_array().unwrap();
        let items: Vec<_> = page.iter().filter(|item| item.is_object()).collect();
        assert_eq!(items[0]["say"], next);
        // What was left out is told, so that the page cannot be written back.
        assert!(page.iter().any(fields::is_abridged));
        seen += items.len();
        next += items.len();
    }
    assert_eq!(seen, 5000);
    assert!(fields::show(&list, "/steps", 5000, 1000).is_err());
    assert!(fields::show(&json!({}), "", 1, 1000).is_err());
    assert_eq!(fields::show(&json!([]), "", 0, 1000).unwrap(), json!([]));
}

/// As a recorded movement is: few items, each with one long text.
#[test]
fn long_texts_are_left_out_until_they_are_asked_for() {
    let keys = "k".repeat(2 * MAX_CONTENT);
    let steps = json!([{ "say": keys }, { "say": keys }]);
    let list = fields::show(&steps, "/steps", 0, MAX_CONTENT).unwrap();
    let marker = list[1]["say"].as_str().unwrap();
    assert!(marker.contains("/steps/1/say"), "{marker}");
    let asked = fields::show(&steps[1]["say"], "/steps/1/say", 0, MAX_CONTENT).unwrap();
    assert_eq!(asked, keys);
}

#[test]
fn several_parts_are_written_together_or_not_at_all() {
    let (project, path) = project(TEA);
    let write_parts = |parts: Value, revision: &Value| {
        let args = json!({ "path": "tea.recipe", "parts": parts, "revision": revision });
        write(
            project.path(),
            &[&CLOSED],
            super::parse(&args.to_string()).unwrap(),
        )
    };
    let now = json!(store::revision(TEA));

    let half = json!([{ "at": "/title", "content": "Chai" }, { "at": "/no/such", "remove": true }]);
    let why = write_parts(half, &now).unwrap_err();
    assert!(
        why.contains("/no/such") && why.contains("Nothing was written"),
        "{why}"
    );
    let neither = write_parts(json!([{ "at": "/title" }]), &now).unwrap_err();
    assert!(neither.contains("`content` or `remove`"), "{neither}");
    let bad = write_parts(json!([{ "at": "/servings", "content": 0 }]), &now).unwrap();
    assert_eq!(bad["written"], false, "{bad}");
    assert_eq!(virtual_fs::read_to_string(&path).unwrap(), TEA);

    let parts = json!([
        { "at": "/steps/-", "content": { "say": "Pour" } },
        { "at": "/steps/0", "remove": true },
        { "at": "/from_later", "content": null }
    ]);
    let told = write_parts(parts, &now).unwrap();
    assert_eq!(told["written"], true, "{told}");
    let expected = json!({ "title": "Tea", "steps": [{ "say": "Pour" }], "from_later": null });
    assert_eq!(on_disk(&path), expected);
    // The file has moved on.
    let late = json!([{ "at": "/title", "content": "Late" }]);
    assert!(
        write_parts(late, &now)
            .unwrap_err()
            .contains("has changed since")
    );
}

#[test]
fn a_call_says_what_to_write_in_one_way() {
    let (project, _) = project(TEA);
    let part = json!([{ "at": "/title", "content": "Chai" }]);
    for args in [
        json!({}),
        json!({ "at": "/title" }),
        json!({ "content": {}, "parts": part }),
        json!({ "at": "/title", "parts": part }),
    ] {
        let mut args = args;
        args["path"] = json!("tea.recipe");
        args["revision"] = json!(store::revision(TEA));
        let args = super::parse(&args.to_string()).unwrap();
        let why = write(project.path(), &[&CLOSED], args).unwrap_err();
        assert!(why.contains("either `content`"), "{why}");
    }
}

#[test]
fn parts_are_put_in_their_place() {
    let mut whole = json!({ "a": [1, 2], "b": {} });
    fields::place(&mut whole, "/a/1", json!(3)).unwrap();
    fields::place(&mut whole, "/a/-", json!(4)).unwrap();
    fields::place(&mut whole, "/b/x~1y", json!(5)).unwrap();
    assert_eq!(whole, json!({ "a": [1, 3, 4], "b": { "x/y": 5 } }));
    for nowhere in ["/a/9", "/c/d", "a", "/a/1/x"] {
        assert!(fields::place(&mut whole, nowhere, json!(0)).is_err());
        assert!(fields::remove(&mut whole, nowhere).is_err());
    }
    fields::remove(&mut whole, "/a/0").unwrap();
    fields::remove(&mut whole, "/b/x~1y").unwrap();
    assert_eq!(whole, json!({ "a": [3, 4], "b": {} }));
}

#[test]
fn a_type_is_described_with_or_without_its_dot() {
    for name in ["recipe", ".Recipe"] {
        let told = describe(&[&CLOSED], name).unwrap();
        assert_eq!(told["format"]["example"]["title"], "Tea");
        assert_eq!(told["type"], "recipe");
    }
    let why = describe(&[&CLOSED], "song").unwrap_err();
    assert!(why.contains("recipe"), "{why}");
}

#[test]
fn the_tools_are_listed_with_a_schema() {
    let tools: Vec<_> = pulsar_plugins::inventory::iter::<pulsar_mcp::McpToolRegistration>
        .into_iter()
        .filter(|tool| tool.name.starts_with("asset_"))
        .collect();
    assert_eq!(tools.len(), 4);
    for tool in tools {
        let schema: Value = serde_json::from_str(tool.input_schema).expect(tool.name);
        assert_eq!(schema["type"], "object");
    }
}

// ---- open in an editor ---------------------------------------------------------------

struct RecipeEditor {
    path: PathBuf,
    text: String,
    saved: bool,
    save_failed: Option<String>,
    /// What it held before each step.
    history: Vec<String>,
}

impl RecipeEditor {
    fn open(path: PathBuf, cx: &mut Context<Self>) -> Self {
        track_asset(cx);
        Self {
            text: virtual_fs::read_to_string(&path).unwrap(),
            path,
            saved: true,
            save_failed: None,
            history: Vec::new(),
        }
    }
}

impl EditsAsset for RecipeEditor {
    fn asset_path(&self) -> Option<&Path> {
        Some(&self.path)
    }

    fn asset_state(&self, _: &App) -> OpenAssetState {
        OpenAssetState::Ready {
            text: self.text.clone(),
            saved: self.saved,
            save_failed: self.save_failed.clone(),
        }
    }

    fn replace_asset(&mut self, text: &str, cx: &mut Context<Self>) -> Result<(), String> {
        self.history
            .push(std::mem::replace(&mut self.text, text.to_owned()));
        self.saved = false;
        let text = text.to_owned();
        ui_common::document_io::write(
            cx,
            self.path.clone(),
            move |path| {
                virtual_fs::write_file(path, text.as_bytes()).map_err(|error| error.to_string())
            },
            |editor, result, _| {
                editor.saved = result.is_ok();
                editor.save_failed = result.err();
            },
        );
        Ok(())
    }
}

/// Runs `call` as the server does, off the UI thread, while that one serves it.
fn beside_the_ui<R: Send + 'static>(
    cx: &mut TestAppContext,
    call: impl FnOnce() -> R + Send + 'static,
) -> R {
    let worker = std::thread::spawn(call);
    while !worker.is_finished() {
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    worker.join().unwrap()
}

/// One test for all of it: the bridge to the UI thread is made once in a
/// process.
#[gpui::test]
fn an_open_file_is_replaced_through_its_editor_as_one_step(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    cx.update(ui_common::ui_call::install);
    let (project, path) = project(TEA);
    let root = project.path().to_path_buf();
    let read_now = |cx: &mut TestAppContext| {
        let root = root.clone();
        let args = read_args("tea.recipe", "");
        beside_the_ui(cx, move || read(&root, &[&OPEN], &args)).unwrap()
    };
    let write_now = |cx: &mut TestAppContext, content, revision: &Value| {
        let root = root.clone();
        let args = write_args(content, revision.as_str().unwrap());
        beside_the_ui(cx, move || write(&root, &[&OPEN], args))
    };

    // Closed, though the type has an editor.
    let held = read_now(cx);
    assert_eq!(held["open_in_editor"], false);
    let told = write_now(cx, json!({ "title": "Chai" }), &held["revision"]).unwrap();
    assert_eq!(told["written"], true, "{told}");
    assert_eq!(told["removed_fields"], json!(["from_later"]));

    let editor = cx.new(|cx| RecipeEditor::open(path.clone(), cx));
    let held = read_now(cx);
    assert_eq!(held["open_in_editor"], true);
    let told = write_now(cx, json!({ "title": "Mint tea" }), &held["revision"]).unwrap();
    assert_eq!(
        (&told["written"], &told["open_in_editor"]),
        (&json!(true), &json!(true)),
        "{told}"
    );
    assert_eq!(on_disk(&path)["title"], "Mint tea");
    editor.read_with(cx, |editor, _| {
        assert_eq!(editor.history.len(), 1);
        assert!(editor.saved);
    });

    // Another program wrote the same in another way, and then something else.
    let same = br#"{ "title": "Mint tea", "servings": 2 }"#;
    virtual_fs::write_file(&path, same).unwrap();
    let held = read_now(cx);
    assert_eq!(held["content"]["title"], "Mint tea");
    virtual_fs::write_file(&path, br#"{ "title": "Pulled" }"#).unwrap();
    let root_now = root.clone();
    let read = beside_the_ui(cx, move || {
        read(&root_now, &[&OPEN], &read_args("tea.recipe", ""))
    });
    assert!(read.unwrap_err().contains("another program"));
    let why = write_now(cx, json!({ "title": "Coffee" }), &held["revision"]).unwrap_err();
    assert!(why.contains("another program") && why.contains("Nothing was written"));
    editor.read_with(cx, |editor, _| assert_eq!(editor.history.len(), 1));
    assert_eq!(on_disk(&path)["title"], "Pulled");
    virtual_fs::write_file(&path, same).unwrap();

    // Unsaved changes are read, and never written over.
    editor.update(cx, |editor, _| {
        editor.text = r#"{"title":"Half typed"}"#.to_owned();
        editor.saved = false;
    });
    let held = read_now(cx);
    assert_eq!(held["content"]["title"], "Half typed");
    assert_eq!(held["unsaved_changes"], true);
    let why = write_now(cx, json!({ "title": "Coffee" }), &held["revision"]).unwrap_err();
    assert!(why.contains("not saved") && why.contains("Nothing was written"));
    editor.read_with(cx, |editor, _| assert_eq!(editor.history.len(), 1));
    assert_eq!(on_disk(&path)["title"], "Mint tea");

    // Its tab closed, the file is written on disk again.
    drop(editor);
    cx.run_until_parked();
    let held = read_now(cx);
    assert_eq!(held["open_in_editor"], false);
    let told = write_now(cx, json!({ "title": "Coffee" }), &held["revision"]).unwrap();
    assert_eq!(told["written"], true, "{told}");
    assert_eq!(on_disk(&path)["title"], "Coffee");
}
