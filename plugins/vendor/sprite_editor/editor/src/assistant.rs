//! What an assistant and other tools need to read and write `.sprite` files
//! ([`AssetFormat`]): how one is laid out, and what is wrong with one.

use std::collections::HashSet;

use engine_fs::virtual_fs;
use plugin_editor_api::{
    AssetCompanions, AssetEditor, AssetFile, AssetFormat, AssetProblem, CheckedAsset,
    CompanionFile, ProblemLevel,
};
use serde_json::{json, Map, Value};
use sprite_format::document::Document;
use sprite_format::{
    io, BlendMode, Direction, SliceKind, Sprite, EXTENSION, MAX_DIM, MAX_SHEET_PIXELS,
};

use crate::panel::SpriteEditor;

/// The format, for the plugin's registrations.
pub fn format(origin: &'static str) -> AssetFormat {
    AssetFormat {
        origin,
        extension: EXTENSION,
        title: "Sprite",
        summary: "A pixel picture with layers and frames, its named animations and its hit boxes.",
        describe,
        check,
        editor: Some(AssetEditor::of::<SpriteEditor>()),
    }
}

/// What is saved with it.
pub fn companions(origin: &'static str) -> AssetCompanions {
    AssetCompanions {
        origin,
        extension: EXTENSION,
        files: sheet,
    }
}

/// How long a frame may show, in milliseconds: what the timeline's field takes.
const FRAME_MS: std::ops::RangeInclusive<u32> = 10..=60_000;

/// `sprite` as its file holds it.
pub(crate) fn text_of(sprite: &Sprite) -> Result<String, String> {
    let bytes = io::to_bytes(sprite).map_err(|error| error.to_string())?;
    String::from_utf8(bytes).map_err(|error| error.to_string())
}

/// The sprite in a file's text. A blank one is a new sprite, as in the editor.
pub(crate) fn sprite_of(text: &str) -> Result<Sprite, String> {
    Document::from_file(None, Some(text.as_bytes())).map(|document| document.sprite)
}

// ── How it is laid out ──────────────────────────────────────────────────────

/// Every field, by where it is: `[]` is each item of a list.
const MEANINGS: &[(&str, &str)] = &[
    ("version", "Of the file's layout."),
    ("width", "The canvas's width in pixels. Every cel has this size."),
    ("height", "The canvas's height in pixels."),
    ("layers", "The layers, bottom to top. At least one."),
    ("layers[].id", "A whole number that keeps it the same layer while others are added. Leave it out for a new one, and never change it."),
    ("layers[].name", "For people."),
    ("layers[].visible", "false leaves it out of the picture."),
    ("layers[].locked", "true keeps a person from drawing on it."),
    ("layers[].opacity", "0 to 1."),
    ("layers[].blend", "How it goes over the layers below: see `blend`."),
    ("layers[].reference", "true shows it while editing only."),
    ("layers[].cels", "The pixels: one for each frame, in their order. null is empty; else a PNG file of the canvas's size with straight alpha, in base64."),
    ("frames", "The frames, in their order. At least one."),
    ("frames[].id", "As a layer's."),
    ("frames[].duration_ms", "How long it shows, in milliseconds."),
    ("tags", "The named animations, which a sprite animator plays by name."),
    ("tags[].id", "As a layer's."),
    ("tags[].name", "Unique in the file."),
    ("tags[].from", "The number of its first frame, from 0."),
    ("tags[].to", "The number of its last frame."),
    ("tags[].direction", "How it plays: see `direction`."),
    ("tags[].repeat", "How many times it plays; 0 forever."),
    ("tags[].color", "Its colour in the timeline: [red, green, blue], 0 to 255."),
    ("slices", "Rectangles of the canvas with a meaning."),
    ("slices[].id", "As a layer's."),
    ("slices[].name", "Unique in the file."),
    ("slices[].kind", "See `kind`."),
    ("slices[].rect", "[x, y, width, height] in pixels, from the top left."),
    ("slices[].nine", "null, or the borders that keep their size when it is stretched: [left, top, right, bottom]."),
    ("slices[].pivot", "null, or a point inside it: [x, y]."),
    ("palette", "The swatches a person draws with."),
    ("palette.colors", "A list of [red, green, blue, opacity], 0 to 255."),
    ("pivot", "The point the sprite is placed by: [x, y] in pixels."),
    ("pixels_per_unit", "Pixels to a metre."),
    ("grid", "The guide lines of the editor, and the cells of an imported sheet."),
    ("grid.x", "Where the lines start, in pixels."),
    ("grid.y", "Where the lines start, in pixels."),
    ("grid.w", "A cell's width."),
    ("grid.h", "A cell's height."),
    ("background", "null, or the colour behind the canvas in the editor: [red, green, blue, opacity]."),
];

/// A small sprite with one of everything.
fn example() -> sprite_format::Result<Sprite> {
    let mut sprite = Sprite::new(8, 8)?;
    sprite.palette.colors.truncate(4);
    sprite.add_frame(0);
    sprite.cel_mut(0, 0).pixels[..4].copy_from_slice(&[255, 0, 0, 255]);
    let tag = sprite.add_tag(0, 1);
    sprite.tags[tag].name = "idle".to_owned();
    let slice = sprite.add_slice(SliceKind::Hitbox, [1, 1, 6, 6]);
    sprite.slices[slice].name = "body".to_owned();
    // Small ids that are the same every time.
    let ids = sprite.layers.iter_mut().map(|layer| &mut layer.id);
    let ids = ids.chain(sprite.frames.iter_mut().map(|frame| &mut frame.id));
    let ids = ids.chain(sprite.tags.iter_mut().map(|tag| &mut tag.id));
    let ids = ids.chain(sprite.slices.iter_mut().map(|slice| &mut slice.id));
    ids.for_each(|id| *id = 0);
    sprite.assign_ids();
    Ok(sprite)
}

fn describe() -> String {
    let example = example().map_err(|error| error.to_string());
    let example = example.and_then(|sprite| text_of(&sprite));
    let example: Value = example
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()))
        .unwrap_or_default();
    let file: Map<_, _> = MEANINGS
        .iter()
        .map(|(at, meaning)| ((*at).to_owned(), json!(meaning)))
        .collect();
    let kinds: Map<_, _> = SliceKind::ALL
        .iter()
        .map(|kind| {
            let meaning = match kind {
                SliceKind::Region => "A named part of the picture.",
                SliceKind::Hitbox => "Where it deals damage.",
                SliceKind::Hurtbox => "Where it takes damage.",
                SliceKind::Socket => "A point to attach something to: the rectangle's middle.",
            };
            (format!("{kind:?}"), json!(meaning))
        })
        .collect();
    json!({
        "file": file,
        "blend": BlendMode::ALL,
        "direction": Direction::ALL,
        "kind": kinds,
        "limits": {
            "width and height": [1, MAX_DIM],
            "duration_ms": [FRAME_MS.start(), FRAME_MS.end()],
            "pixels of the sheet": format!("At most {MAX_SHEET_PIXELS}. It holds the frames in \
                                            equal cells, as nearly as many down as across."),
        },
        "notes": "`a[].b` is the field b of each item of the list a. To add or remove a frame, \
                  change `frames` and the `cels` of every layer alike, and the frame numbers of \
                  the tags behind it. A game draws the sheet that is saved beside the sprite \
                  (`hero.sheet.png` for `hero.sprite`); it is made from this file at each write.",
        "example": example,
    })
    .to_string()
}

// ── What is wrong with one ──────────────────────────────────────────────────

/// The first field of `given` that is not in `kept`: one this build does not
/// know, since every field it knows is written.
fn unknown(given: &Value, kept: &Value, at: &str) -> Option<String> {
    match (given, kept) {
        (Value::Object(given), Value::Object(kept)) => given.iter().find_map(|(name, value)| {
            let at = format!("{at}/{name}");
            match kept.get(name) {
                Some(kept) => unknown(value, kept, &at),
                None => Some(at),
            }
        }),
        (Value::Array(given), Value::Array(kept)) => given
            .iter()
            .zip(kept)
            .enumerate()
            .find_map(|(n, (given, kept))| unknown(given, kept, &format!("{at}/{n}"))),
        _ => None,
    }
}

struct Problems(Vec<AssetProblem>);

impl Problems {
    fn warn(&mut self, at: impl Into<String>, message: impl Into<String>) {
        self.0.push(AssetProblem {
            level: ProblemLevel::Warning,
            at: at.into(),
            message: message.into(),
        });
    }

    /// Names that something looks up, where the first of two alike is found.
    fn names<'a>(&mut self, list: &str, names: impl Iterator<Item = &'a str>) {
        let mut seen = HashSet::new();
        for (n, name) in names.enumerate() {
            if !seen.insert(name) {
                let message = format!("Another one before it is called \"{name}\" too.");
                self.warn(format!("/{list}/{n}/name"), message);
            }
        }
    }
}

/// The sheet beside the sprite, which a game draws.
fn sheet(file: &AssetFile, text: &str) -> Result<Vec<CompanionFile>, String> {
    let (contents, _) = io::export_sheet(&sprite_of(text)?).map_err(|error| error.to_string())?;
    let path = Document::sheet_path(&file.path);
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    Ok(vec![CompanionFile {
        name: name.into_owned(),
        contents,
    }])
}

/// Whether the file on disk holds one of `texts`, and the sheet beside it is
/// not the one that goes with it. Any other text is about to replace both.
fn sheet_is_stale(file: &AssetFile, texts: [&str; 2]) -> bool {
    let Ok(held) = virtual_fs::read_file(&file.path) else {
        return false;
    };
    let Some(text) = texts.into_iter().find(|text| text.as_bytes() == held) else {
        return false;
    };
    let beside = virtual_fs::read_file(&Document::sheet_path(&file.path)).ok();
    sheet(file, text).is_ok_and(|files| files.first().map(|file| &file.contents) != beside.as_ref())
}

/// Why the sheet of the sprite in `given` cannot be made, if its size is one a
/// canvas can have. Read before any pixel is decoded.
fn sheet_too_large(given: &Value) -> Option<String> {
    let side = |name: &str| {
        let side = u32::try_from(given[name].as_u64()?).ok()?;
        (1..=MAX_DIM).contains(&side).then_some(side)
    };
    let (width, height) = (side("width")?, side("height")?);
    let frames = given["frames"].as_array()?.len();
    let size = io::SheetLayout::new(frames, width, height).size();
    size.err().map(|error| error.to_string())
}

fn check(file: &AssetFile, text: &str) -> Result<CheckedAsset, String> {
    let given: Value = serde_json::from_str(text).unwrap_or_default();
    if let Some(message) = sheet_too_large(&given) {
        return Ok(CheckedAsset {
            text: text.to_owned(),
            problems: vec![AssetProblem {
                level: ProblemLevel::Error,
                at: "/frames".to_owned(),
                message,
            }],
        });
    }
    let sprite = sprite_of(text)?;
    let kept = text_of(&sprite)?;
    let written: Value = serde_json::from_str(&kept).map_err(|error| error.to_string())?;
    if let Some(at) = unknown(&given, &written, "") {
        return Err(format!(
            "this version knows no field {at}, and would lose it"
        ));
    }

    let mut problems = Problems(Vec::new());
    for (n, layer) in sprite.layers.iter().enumerate() {
        if !(0.0..=1.0).contains(&layer.opacity) {
            let at = format!("/layers/{n}/opacity");
            problems.warn(at, format!("{} is outside 0 to 1.", layer.opacity));
        }
    }
    for (n, frame) in sprite.frames.iter().enumerate() {
        if !FRAME_MS.contains(&frame.duration_ms) {
            let (from, to) = (FRAME_MS.start(), FRAME_MS.end());
            let message = format!("{} is outside {from} to {to}.", frame.duration_ms);
            problems.warn(format!("/frames/{n}/duration_ms"), message);
        }
    }
    for (n, tag) in sprite.tags.iter().enumerate() {
        let asked = &given["tags"][n];
        if asked["from"] != json!(tag.from) || asked["to"] != json!(tag.to) {
            let message = format!(
                "The sprite has the frames 0 to {}: \"{}\" becomes {} to {}.",
                sprite.frames.len() - 1,
                tag.name,
                tag.from,
                tag.to
            );
            problems.warn(format!("/tags/{n}"), message);
        }
    }
    let (width, height) = (i64::from(sprite.width), i64::from(sprite.height));
    for (n, slice) in sprite.slices.iter().enumerate() {
        let [x, y, w, h] = slice.rect.map(i64::from);
        if w <= 0 || h <= 0 || x < 0 || y < 0 || x + w > width || y + h > height {
            let message = format!("It is not inside the canvas, {width} x {height} pixels.");
            problems.warn(format!("/slices/{n}/rect"), message);
        }
    }
    problems.names("tags", sprite.tags.iter().map(|tag| tag.name.as_str()));
    problems.names(
        "slices",
        sprite.slices.iter().map(|slice| slice.name.as_str()),
    );
    if sprite.pixels_per_unit.is_nan() || sprite.pixels_per_unit <= 0.0 {
        problems.warn("/pixels_per_unit", "It has to be more than 0.");
    }
    if sheet_is_stale(file, [text, &kept]) {
        problems.warn(
            "",
            "Before any write by this call, the sheet beside the sprite, which a game draws, was \
             missing or not made from it. Writing the sprite makes the sheet anew, also with \
             unchanged contents.",
        );
    }
    Ok(CheckedAsset {
        text: kept,
        problems: problems.0,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::{TestAppContext, VisualTestContext};
    use plugin_editor_api::{OpenAssetState, UndoService};

    use core::prelude::v1::test;

    use super::*;

    fn file(path: PathBuf) -> AssetFile {
        AssetFile {
            project: path.parent().map(PathBuf::from).unwrap_or_default(),
            relative: "hero.sprite".to_owned(),
            path,
        }
    }

    fn checked(value: &Value) -> Result<CheckedAsset, String> {
        check(&file("no_project/hero.sprite".into()), &value.to_string())
    }

    fn example_json() -> Value {
        let layout: Value = serde_json::from_str(&describe()).unwrap();
        layout["example"].clone()
    }

    /// Where the problems are.
    fn at(checked: &CheckedAsset) -> Vec<&str> {
        checked.problems.iter().map(|p| p.at.as_str()).collect()
    }

    #[test]
    fn the_example_works_and_every_field_is_described() {
        let example = example_json();
        let checked = checked(&example).unwrap();
        assert!(checked.works() && at(&checked).is_empty());
        assert_eq!(
            serde_json::from_str::<Value>(&checked.text).unwrap(),
            example
        );

        fn fields(value: &Value, at: &str, out: &mut Vec<String>) {
            match value {
                Value::Object(all) => {
                    for (name, value) in all {
                        let dot = if at.is_empty() { "" } else { "." };
                        let at = format!("{at}{dot}{name}");
                        fields(value, &at, out);
                        out.push(at);
                    }
                }
                Value::Array(items) => {
                    let item = items.first().filter(|item| item.is_object());
                    item.map_or((), |item| fields(item, &format!("{at}[]"), out));
                }
                _ => {}
            }
        }
        let mut written = Vec::new();
        fields(&example, "", &mut written);
        written.sort();
        let mut described: Vec<_> = MEANINGS.iter().map(|(at, _)| (*at).to_owned()).collect();
        described.sort();
        assert_eq!(written, described);
        assert_eq!(describe(), describe(), "the same every time");
    }

    #[test]
    fn a_wrong_file_is_refused_with_the_reason() {
        let refused = |change: fn(&mut Value)| {
            let mut value = example_json();
            change(&mut value);
            checked(&value).unwrap_err()
        };
        for (why, part) in [
            (
                refused(|v| v["frames"][0]["from_later"] = json!(1)),
                "/frames/0/from_later",
            ),
            (
                refused(|v| v["layers"][0]["cels"] = json!([null])),
                "1 cels for 2 frames",
            ),
            (refused(|v| v["layers"][0]["cels"][1] = json!("?")), "cel 1"),
            (refused(|v| v["width"] = json!(9)), "8x8"),
            (refused(|v| v["slices"][0]["kind"] = json!("Box")), "Hitbox"),
            (refused(|v| v["version"] = json!(99)), "newer"),
        ] {
            assert!(why.contains(part), "{why}");
        }
    }

    #[test]
    fn what_is_probably_not_meant_is_told_of() {
        let mut value = example_json();
        value["layers"][0]["opacity"] = json!(3);
        value["tags"][0]["to"] = json!(7);
        value["slices"][0]["rect"] = json!([4, 4, 8, 8]);
        let tag = value["tags"][0].clone();
        value["tags"].as_array_mut().unwrap().push(tag);
        let checked = checked(&value).unwrap();
        assert!(checked.works());
        assert_eq!(
            at(&checked),
            [
                "/layers/0/opacity",
                "/tags/0",
                "/tags/1",
                "/slices/0/rect",
                "/tags/1/name"
            ]
        );
    }

    /// A sprite of empty frames, as text.
    fn empty_frames(side: u32, frames: usize) -> String {
        let mut sprite = Sprite::new(side, side).unwrap();
        for _ in 1..frames {
            sprite.add_frame(0);
        }
        text_of(&sprite).unwrap()
    }

    #[test]
    fn a_sheet_no_game_could_load_is_an_error() {
        let file = file("no_project/hero.sprite".into());
        let large = check(&file, &empty_frames(MAX_DIM, 64)).unwrap();
        assert!(!large.works());
        assert_eq!(at(&large), ["/frames"]);
        let message = &large.problems[0].message;
        assert!(message.contains(&MAX_SHEET_PIXELS.to_string()), "{message}");
        assert!(sheet(&file, &large.text).is_err());

        // The most there is room for.
        assert!(check(&file, &empty_frames(MAX_DIM, 2)).unwrap().works());
    }

    /// `text` in a file at `path`, open in an editor.
    fn opened<'a>(
        path: &std::path::Path,
        text: &str,
        cx: &'a mut TestAppContext,
    ) -> (gpui::Entity<SpriteEditor>, &'a mut VisualTestContext) {
        cx.executor().allow_parking();
        cx.update(ui::init);
        std::fs::write(path, text).unwrap();
        let path = path.to_owned();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            SpriteEditor::open(path, UndoService::new(), window, cx)
        });
        cx.run_until_parked();
        (editor, cx)
    }

    /// Nobody loses what they drew, and the status says what is missing.
    #[gpui::test]
    fn a_sprite_with_too_large_a_sheet_is_saved_without_it(cx: &mut TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hero.sprite");
        // 12 x 11 frames of 1024 x 1024.
        let (editor, cx) = opened(&path, &empty_frames(1024, 129), cx);

        editor.update(cx, |editor, cx| {
            editor.act(cx, |doc| {
                doc.structural("Slower", |sprite| {
                    sprite.frames[0].duration_ms = 1234;
                    Ok(())
                });
            });
            editor.save(cx);
        });
        ui_common::document_io::wait_for_writes();
        cx.run_until_parked();

        let look = format("test").editor.unwrap().look;
        let state = cx.update(|_, cx| look(&path, cx));
        let on_disk = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            state,
            Some(OpenAssetState::Ready {
                text: on_disk.clone(),
                saved: true,
                save_failed: None,
            })
        );
        assert_eq!(sprite_of(&on_disk).unwrap().frames[0].duration_ms, 1234);
        assert!(!Document::sheet_path(&path).exists());
        let status = editor.read_with(cx, |editor, _| editor.doc.status.clone());
        assert!(status.contains(&MAX_SHEET_PIXELS.to_string()), "{status}");
    }

    /// The UI thread neither encodes nor decodes it.
    #[gpui::test]
    fn a_large_sprite_is_read_and_replaced_in_the_background(cx: &mut TestAppContext) {
        let drawn = |colour: u8| {
            let mut sprite = Sprite::new(1024, 1024).unwrap();
            let cel = &mut sprite.cel_mut(0, 0).pixels;
            sprite_format::raster::put(cel, 1024, 1024, 5, 5, [colour, 0, 0, 255]);
            text_of(&sprite).unwrap()
        };
        let (first, next) = (drawn(1), drawn(2));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hero.sprite");
        let (editor, cx) = opened(&path, &first, cx);
        let tools = format("test").editor.unwrap();
        let look = |cx: &mut VisualTestContext| cx.update(|_, cx| (tools.look)(&path, cx));
        let ready = |text: &String, saved| {
            Some(OpenAssetState::Ready {
                text: text.clone(),
                saved,
                save_failed: None,
            })
        };

        assert_eq!(look(cx), Some(OpenAssetState::Reading));
        cx.run_until_parked();
        assert_eq!(look(cx), ready(&first, true));

        cx.update(|_, cx| (tools.replace)(&path, &next, cx))
            .unwrap();
        assert_eq!(look(cx), ready(&first, false), "it is still being read");
        assert!(cx
            .update(|_, cx| (tools.replace)(&path, &next, cx))
            .is_err());
        cx.run_until_parked();
        ui_common::document_io::wait_for_writes();
        cx.run_until_parked();
        assert_eq!(look(cx), ready(&next, true));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), next);

        editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
        look(cx);
        cx.run_until_parked();
        assert_eq!(look(cx), ready(&first, false));
    }

    #[test]
    fn a_stale_sheet_is_told_of() {
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path().join("hero.sprite"));
        let text = check(&file, &example_json().to_string()).unwrap().text;
        let warned = |text: &str| !check(&file, text).unwrap().problems.is_empty();
        assert!(!warned(&text), "no file yet");

        std::fs::write(&file.path, &text).unwrap();
        assert!(warned(&text), "no sheet");
        let other = text_of(&Sprite::new(4, 4).unwrap()).unwrap();
        assert!(!warned(&other), "the write replaces both");

        let [beside] = &sheet(&file, &text).unwrap()[..] else {
            panic!("one sheet");
        };
        let path = dir.path().join(&beside.name);
        std::fs::write(&path, &beside.contents).unwrap();
        assert!(!warned(&text));
        std::fs::write(&path, b"another").unwrap();
        assert!(warned(&text));
    }

    #[gpui::test]
    fn an_open_sprite_is_replaced_as_one_step_and_saved(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        cx.update(ui::init);
        let dir = tempfile::tempdir().unwrap();
        let file = file(dir.path().join("hero.sprite"));
        let first = text_of(&Sprite::new(4, 4).unwrap()).unwrap();
        std::fs::write(&file.path, &first).unwrap();
        let opened = file.path.clone();
        let (editor, cx) = cx.add_window_view(move |window, cx| {
            SpriteEditor::open(opened, UndoService::new(), window, cx)
        });
        cx.run_until_parked();

        let tools = format("test").editor.unwrap();
        let look = |cx: &mut VisualTestContext| {
            cx.run_until_parked();
            match cx.update(|_, cx| (tools.look)(&file.path, cx)) {
                Some(OpenAssetState::Ready { text, saved, .. }) => (text, saved),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(look(cx), (first.clone(), true));

        let next = check(&file, &example_json().to_string()).unwrap();
        cx.update(|_, cx| (tools.replace)(&file.path, &next.text, cx))
            .unwrap();
        cx.run_until_parked();
        ui_common::document_io::wait_for_writes();
        assert_eq!(look(cx), (next.text.clone(), true));
        assert_eq!(std::fs::read_to_string(&file.path).unwrap(), next.text);
        // The editor took the text as given; it is what it would have made.
        let made = editor.read_with(cx, |editor, _| text_of(&editor.doc.sprite));
        assert_eq!(made, Ok(next.text.clone()));
        // The editor and the tools write the same sheet.
        let [beside] = &sheet(&file, &next.text).unwrap()[..] else {
            panic!("one sheet");
        };
        assert_eq!(beside.name, "hero.sheet.png");
        assert_eq!(
            std::fs::read(dir.path().join(&beside.name)).unwrap(),
            beside.contents
        );

        editor.update_in(cx, |editor, window, cx| editor.undo(window, cx));
        assert_eq!(look(cx), (first, false));
        assert!(!editor.read_with(cx, |editor, _| editor.doc.can_undo()));
    }
}
