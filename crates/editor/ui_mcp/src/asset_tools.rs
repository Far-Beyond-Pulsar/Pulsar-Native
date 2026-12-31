//! One set of tools for the asset files of every plugin: list the file types,
//! describe one, read a file and write a file.
//!
//! A plugin registers what is particular to a file type
//! ([`AssetFormat`]: how it is laid out, what is wrong with a text, which editor
//! can have it open). What all of them share is here: a call stays inside the
//! project ([`target`]), a file that is open is changed through its editor and a
//! closed one is written whole ([`store`]), and no field is lost on the way
//! ([`fields`]). No tool here creates a file: `create_file_of_type` does.

mod fields;
mod store;
mod target;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};

use fields::Shorter;

use plugin_editor_api::{AssetFile, AssetFormat, AssetProblem, CheckedAsset, ProblemLevel};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};

/// The most characters of a file that one answer holds, unless all of it is
/// asked for.
const MAX_CONTENT: usize = 20_000;

const NOTHING_WRITTEN: &str = "Nothing was written.";

// ---- the calls -----------------------------------------------------------------------

/// Where a file is and which part of it a call is about.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    at: String,
    #[serde(default)]
    from: usize,
    #[serde(default)]
    whole: bool,
}

/// One change of a part of a file.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Part {
    at: String,
    #[serde(default, deserialize_with = "given")]
    content: Option<Value>,
    #[serde(default)]
    remove: bool,
}

/// A `null` that is there is a value, and none at all is not.
fn given<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Value>, D::Error> {
    Value::deserialize(value).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteArgs {
    path: String,
    #[serde(default, deserialize_with = "given")]
    content: Option<Value>,
    #[serde(default)]
    at: String,
    #[serde(default)]
    parts: Vec<Part>,
    #[serde(default)]
    revision: Option<String>,
    #[serde(default)]
    check_only: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescribeArgs {
    #[serde(rename = "type")]
    file_type: String,
}

fn parse<T: DeserializeOwned>(arguments: &str) -> Result<T, String> {
    serde_json::from_str(arguments).map_err(|error| format!("the arguments do not fit: {error}"))
}

fn answer(done: Result<Value, String>) -> ToolResult {
    match done {
        Ok(told) => ToolResult::json(&told),
        Err(why) => ToolResult::error(why),
    }
}

/// The formats of the enabled plugins.
fn formats() -> Vec<&'static AssetFormat> {
    let mut formats: Vec<_> = pulsar_plugins::registered::<AssetFormat>().collect();
    formats.sort_by_key(|format| format.extension);
    formats
}

fn project() -> Result<PathBuf, String> {
    engine_state::get_project_path()
        .map(PathBuf::from)
        .ok_or_else(|| "no project is open".to_owned())
}

fn asset_list_types(_: &str) -> ToolResult {
    let formats = formats();
    ToolResult::json(&json!({
        "count": formats.len(),
        "types": formats.iter().map(|format| summary_of(format)).collect::<Vec<_>>(),
    }))
}

fn asset_describe_type(arguments: &str) -> ToolResult {
    answer(parse(arguments).and_then(|args: DescribeArgs| describe(&formats(), &args.file_type)))
}

fn asset_read(arguments: &str) -> ToolResult {
    answer(parse(arguments).and_then(|args| read(&project()?, &formats(), &args)))
}

fn asset_write(arguments: &str) -> ToolResult {
    answer(parse(arguments).and_then(|args| write(&project()?, &formats(), args)))
}

// ---- types ---------------------------------------------------------------------------

/// The id `create_file_of_type` makes such a file by.
fn file_type_id(extension: &str) -> Option<String> {
    let manager = plugin_manager::global()?.read();
    let types = manager.file_type_registry().get_all_file_types();
    let mut types = types.into_iter();
    let found = types.find(|file_type| file_type.extension.eq_ignore_ascii_case(extension));
    found.map(|file_type| file_type.id.to_string())
}

fn summary_of(format: &AssetFormat) -> Value {
    let plugin = match pulsar_plugins::owner_of(format.origin) {
        pulsar_plugins::Owner::Plugin(plugin) => plugin.id.clone(),
        _ => format.origin.to_owned(),
    };
    json!({
        "type": format.extension,
        "title": format.title,
        "summary": format.summary,
        "file_type_id": file_type_id(format.extension),
        "plugin": plugin,
    })
}

fn describe(formats: &[&'static AssetFormat], file_type: &str) -> Result<Value, String> {
    let wanted = file_type.trim_start_matches('.');
    let format = formats
        .iter()
        .find(|format| format.extension.eq_ignore_ascii_case(wanted))
        .ok_or_else(|| target::no_such_type(file_type, formats))?;
    let text = (format.describe)();
    let layout: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
    let mut told = summary_of(format);
    told["format"] = layout;
    Ok(told)
}

// ---- reading -------------------------------------------------------------------------

fn problems_of(problems: &[AssetProblem]) -> Vec<Value> {
    let told = problems.iter().map(|problem| {
        let level = match problem.level {
            ProblemLevel::Error => "error",
            ProblemLevel::Warning => "warning",
            ProblemLevel::Note => "note",
        };
        json!({ "level": level, "at": problem.at, "message": problem.message })
    });
    told.collect()
}

/// The file as JSON. A new file can be empty: what it stands for is what the
/// check makes of it, without what it makes up anew each time. The file has no id
/// until it is written, so none is told that something could refer to.
fn contents(format: &AssetFormat, file: &AssetFile, text: &str) -> Option<Value> {
    let parsed = serde_json::from_str::<Value>(text).ok();
    if let Some(value) = parsed.filter(|value| !value.is_null()) {
        return Some(value);
    }
    let made =
        || -> Option<Value> { serde_json::from_str(&(format.check)(file, text).ok()?.text).ok() };
    let mut value = made()?;
    fields::remove_made_up(&mut value, &made()?);
    Some(value)
}

fn read(root: &Path, formats: &[&'static AssetFormat], args: &ReadArgs) -> Result<Value, String> {
    let (format, file) = target::find(root, formats, &args.path)?;
    let held = store::current(format, &file)?;
    let mut told = json!({
        "path": file.relative,
        "type": format.extension,
        "revision": store::revision(&held.text),
        "open_in_editor": held.open,
        "unsaved_changes": !held.saved,
    });
    let checked = (format.check)(&file, &held.text);
    match &checked {
        Ok(checked) => {
            told["works"] = json!(checked.works());
            told["problems"] = json!(problems_of(&checked.problems));
        }
        Err(why) => {
            told["works"] = json!(false);
            told["problems"] = json!([{ "level": "error", "at": "", "message": why }]);
        }
    }
    let Some(whole) = contents(format, &file, &held.text) else {
        let text: String = held.text.chars().take(MAX_CONTENT).collect();
        told["text"] = json!(text);
        return Ok(told);
    };
    let part = whole
        .pointer(&args.at)
        .ok_or_else(|| format!("{} has nothing at `{}`", file.relative, args.at))?;
    let content = match args.whole {
        true => part.clone(),
        false => fields::show(part, &args.at, args.from, MAX_CONTENT)?,
    };
    let abridged = fields::is_abridged(&content);
    told["at"] = json!(args.at);
    told["content"] = content;
    if abridged {
        told["abridged"] = json!(
            "The file is large. A text in <angle brackets> stands for a part that was left out: \
             read it with its `at`, and never write such a text back. To change the file, send \
             only the parts that change (asset_write with `parts`)."
        );
    }
    Ok(told)
}

// ---- writing -------------------------------------------------------------------------

/// What the call wants the whole file to be.
fn proposal(
    format: &AssetFormat,
    file: &AssetFile,
    held: &str,
    args: WriteArgs,
) -> Result<Value, String> {
    let parts = match (args.content, args.parts) {
        (Some(Value::String(text)), parts)
            if args.at.is_empty() && parts.is_empty() && text.trim().is_empty() =>
        {
            return Ok(Value::Null);
        }
        // Some clients send the file as text.
        (Some(Value::String(text)), parts) if args.at.is_empty() && parts.is_empty() => {
            return serde_json::from_str(&text)
                .map_err(|error| format!("`content` is no JSON: {error}."));
        }
        (Some(content), parts) if args.at.is_empty() && parts.is_empty() => return Ok(content),
        (Some(content), parts) if parts.is_empty() => vec![Part {
            at: args.at,
            content: Some(content),
            remove: false,
        }],
        (None, parts) if args.at.is_empty() && !parts.is_empty() => parts,
        _ => return Err("Give either `content`, with or without `at`, or `parts`.".to_owned()),
    };
    let mut whole = contents(format, file, held)
        .ok_or("The file cannot be read, so it can only be written whole, without `at`.")?;
    // Each on what the ones before it made; none is written unless all fit.
    for part in parts {
        match (part.content, part.remove) {
            (Some(content), false) => fields::place(&mut whole, &part.at, content)?,
            (None, true) => fields::remove(&mut whole, &part.at)?,
            _ => {
                let at = part.at;
                return Err(format!(
                    "The part `{at}` needs either `content` or `remove`: true."
                ));
            }
        }
    }
    Ok(whole)
}

/// Refused, for a reason that the caller can act on.
fn refused(file: &AssetFile, why: impl Into<String>, problems: &[AssetProblem]) -> Value {
    json!({
        "written": false,
        "path": file.relative,
        "why": why.into(),
        "problems": problems_of(problems),
    })
}

fn dropped(lists: &[Shorter]) -> String {
    format!(
        "This build would drop items of these lists: {}. An item may be unknown to it, or there \
         twice. Correct those items, or leave them out. If the file makes such a list from \
         other parts of it, change only those parts and leave the list as asset_read gave it.",
        lists
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join(", ")
    )
}

fn write(root: &Path, formats: &[&'static AssetFormat], args: WriteArgs) -> Result<Value, String> {
    let nothing = |why: String| format!("{why} {NOTHING_WRITTEN}");
    let (format, file) = target::find(root, formats, &args.path).map_err(nothing)?;
    if let Some(mount) = engine_fs::virtual_fs::mount_of(&file.path) {
        let why = format!("{mount} belongs to a plugin and is read-only. Copy the file first.");
        return Err(nothing(why));
    }
    let held = store::current(format, &file).map_err(nothing)?;
    if !args.check_only {
        if !held.saved {
            return Err(nothing(store::UNSAVED.to_owned()));
        }
        let Some(revision) = &args.revision else {
            return Err(nothing(
                "`revision` is required: the one that asset_read gave with the contents you \
                 are replacing."
                    .to_owned(),
            ));
        };
        if *revision != store::revision(&held.text) {
            return Err(nothing(store::CHANGED.to_owned()));
        }
    }

    let check_only = args.check_only;
    let is_whole = args.at.is_empty() && args.parts.is_empty();
    let given = proposal(format, &file, &held.text, args).map_err(nothing)?;
    if fields::is_abridged(&given) {
        let why = "It holds a text that asset_read put in place of a part that it left out. Send \
                   only the parts that change with `parts`, or read all of it with `whole`.";
        return Ok(refused(&file, why, &[]));
    }
    // As an empty file is, which stands for a new one.
    let text = match &given {
        Value::Null => String::new(),
        given => given.to_string(),
    };
    if is_whole && fields::is_empty(&given) {
        let holds_nothing = held.text.trim().is_empty()
            || serde_json::from_str(&held.text).is_ok_and(|held: Value| fields::is_empty(&held));
        if !holds_nothing && !store::says_no_more(format, &file, &held.text, &text) {
            let why = "The new contents are empty, so the file would lose everything in it. Give \
                       the new contents in full, or only the parts that change with `parts`.";
            return Ok(refused(&file, why, &[]));
        }
    }
    let checked: CheckedAsset = match (format.check)(&file, &text) {
        Ok(checked) => checked,
        Err(why) => return Ok(refused(&file, why, &[])),
    };
    if !checked.works() {
        let why = "It would not work: see the problems of level error.";
        return Ok(refused(&file, why, &checked.problems));
    }
    let kept: Value = serde_json::from_str(&checked.text).map_err(|error| {
        nothing(format!(
            "the check of {} files is broken: {error}.",
            format.title
        ))
    })?;
    let too_large = fields::too_large(&given, &kept);
    if !too_large.is_empty() {
        let why = format!(
            "These numbers are too large for their fields: {}.",
            too_large.join(", ")
        );
        return Ok(refused(&file, why, &checked.problems));
    }
    // What is written must be a file that works too.
    let of_kept = match (format.check)(&file, &checked.text) {
        Ok(again) if again.works() => None,
        Ok(again) => Some(("it would not work".to_owned(), again.problems)),
        Err(why) => Some((why, Vec::new())),
    };
    if let Some((why, problems)) = of_kept {
        let why = format!("This build could not use the file as it would save it: {why}.");
        return Ok(refused(&file, why, &problems));
    }
    // Those that follow a change elsewhere, and those whose items would be lost.
    let sort_out = |lists: Vec<Shorter>| -> (Vec<Shorter>, Vec<Shorter>) {
        if lists.is_empty() {
            return Default::default();
        }
        let before = || -> Option<(Value, Value)> {
            let kept = (format.check)(&file, &held.text).ok()?.text;
            let held = serde_json::from_str(&held.text).ok()?;
            Some((held, serde_json::from_str(&kept).ok()?))
        };
        match before() {
            Some((held, held_kept)) => lists
                .into_iter()
                .partition(|list| fields::follows(list, &given, &held, &held_kept)),
            None => (Vec::new(), lists),
        }
    };
    let (mut followed, lost) = sort_out(fields::shortened(&given, &kept));
    if !lost.is_empty() {
        return Ok(refused(&file, dropped(&lost), &checked.problems));
    }
    let lost = fields::lost_fields(&given, &kept, |text| {
        let checked = (format.check)(&file, &text.to_string()).ok()?;
        serde_json::from_str(&checked.text).ok()
    });
    match lost {
        Ok(lost) if !lost.fields.is_empty() => {
            let why = format!(
                "This build does not know these fields and would lose them: {}. Correct their \
                 names, or leave them out if they are not needed.",
                lost.fields.join(", ")
            );
            return Ok(refused(&file, why, &checked.problems));
        }
        Ok(left_out) => {
            let (also_followed, lost) = sort_out(left_out.lists);
            if !lost.is_empty() {
                return Ok(refused(&file, dropped(&lost), &checked.problems));
            }
            followed.extend(also_followed);
        }
        Err(why) => return Ok(refused(&file, why, &checked.problems)),
    }
    let followed: Vec<_> = followed
        .iter()
        .map(|list| json!({ "at": list.at, "from": list.from, "to": list.to }))
        .collect();
    let problems = problems_of(&checked.problems);
    if check_only {
        let mut told = json!({
            "written": false,
            "path": file.relative,
            "why": "It was only checked, as asked. It can be written.",
            "problems": problems,
        });
        if !followed.is_empty() {
            told["followed"] = json!(followed);
        }
        return Ok(told);
    }
    let is_same = store::revision(&held.text) == store::revision(&checked.text);
    // Then it is written again for the files beside it.
    let is_stale = is_same
        && !held.open
        && store::is_beside_stale(format, &file, &checked.text)
            .map_err(|why| nothing(format!("{why}.")))?;
    if is_same && !is_stale {
        return Ok(refused(
            &file,
            "The file already holds exactly this.",
            &checked.problems,
        ));
    }

    let stored = store::replace(format, &file, &held, &checked.text)?;
    let mut told = json!({
        "written": true,
        "path": file.relative,
        "revision": store::revision(&stored.text),
        "open_in_editor": stored.open,
        "problems": problems,
    });
    if !followed.is_empty() {
        told["followed"] = json!(followed);
    }
    if !stored.beside.is_empty() {
        told["also_wrote"] = json!(stored.beside);
    }
    let before: Value = serde_json::from_str(&held.text).unwrap_or_default();
    let removed = fields::removed(&before, &kept);
    if !removed.is_empty() {
        told["removed_fields"] = json!(removed);
    }
    Ok(told)
}

// ---- registrations -------------------------------------------------------------------

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_list_types",
        title: "List the asset types you can write",
        description: "List the types of asset file that asset_read and asset_write understand: type (the file extension), title, summary, the plugin it belongs to, and file_type_id, which create_file_of_type takes to make a new one. Next: asset_describe_type.",
        input_schema: r#"{"type":"object","properties":{}}"#,
        annotations: Annotations::READ_ONLY,
        call: asset_list_types,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_describe_type",
        title: "Describe an asset type",
        description: "How a file of one type is laid out: its fields with units, ranges, choices and defaults, and a small example. Read this before you write a file of the type.",
        input_schema: r#"{"type":"object","properties":{"type":{"type":"string","description":"A type from asset_list_types, such as its extension without the dot."}},"required":["type"]}"#,
        annotations: Annotations::READ_ONLY,
        call: asset_describe_type,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_read",
        title: "Read an asset file",
        description: "Read an asset file of the open project as JSON, with what is wrong with it (problems) and a revision, which asset_write needs. A file that is open in an editor is read from the editor, unsaved changes included. Large parts of a large file are left out, and a text in their place says how to read them.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file, relative to the project's folder, or its full path."},"at":{"type":"string","description":"A JSON pointer to the part to read, such as /items/3/name. Default: the whole file."},"from":{"type":"integer","minimum":0,"description":"When `at` names a long list: the first item to show. Default: 0."},"whole":{"type":"boolean","description":"Leave nothing out, however large it is. Default: false."}},"required":["path"]}"#,
        annotations: Annotations::READ_ONLY,
        call: asset_read,
    }
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "asset_write",
        title: "Write an asset file",
        description: "Replace the contents of an asset file of the open project, or only some parts of it with `at` or `parts`, which is the way to change a large file. It is checked first: a file that would not work, or that would lose a field or items of a list, is refused, and the answer has written: false and why. A list that the file makes from its other parts can get shorter with them: the answer then names it in followed. If the file is open in an editor, the change is one step of its undo history and is saved; an editor with unsaved changes is left alone. A closed file is replaced as a whole or not at all, and that cannot be undone. The file must exist: make a new one with create_file_of_type, then read it. Empty contents are refused when the file holds something. Without `at`, fields that you leave out of `content` are removed from the file, so start from what asset_read gave.",
        input_schema: r#"{"type":"object","properties":{"path":{"type":"string","description":"The file, relative to the project's folder, or its full path."},"content":{"description":"The whole file as JSON, laid out as asset_describe_type says; with `at`, the value for that place."},"at":{"type":"string","description":"A JSON pointer to the part to replace, such as /items/3/name. A new field of an object is added; - as the last part adds to the end of a list. Default: the whole file."},"parts":{"type":"array","description":"Several changes at once, instead of `content` and `at`. They are done in order, each on what the ones before it made, and none is written unless all can be.","items":{"type":"object","properties":{"at":{"type":"string","description":"A JSON pointer, as `at` above."},"content":{"description":"The value for that place."},"remove":{"type":"boolean","description":"Remove the field or item instead."}},"required":["at"]}},"revision":{"type":"string","description":"The revision that asset_read gave with the contents you are replacing. Required unless check_only is set."},"check_only":{"type":"boolean","description":"Only check it and write nothing. Default: false."}},"required":["path"]}"#,
        annotations: Annotations::DESTRUCTIVE,
        call: asset_write,
    }
}
