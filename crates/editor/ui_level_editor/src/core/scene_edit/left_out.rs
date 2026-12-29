//! What a save says of the objects it did not write.

use serde_json::Value;

/// How many of the objects that a save left out are named: all of a large
/// checkout do not fit in a notification.
const NAMED: usize = 3;

/// An error with what `saved` left out of `level`, because another program
/// changed it too, and what somebody can do.
pub(super) fn left_out(saved: &level_files::Saved, level: &Value) -> Result<(), String> {
    let count = saved.conflicts.len();
    if count == 0 && !saved.header_conflict {
        return Ok(());
    }
    let mut what = Vec::new();
    if saved.header_conflict {
        what.push("the level's own settings".to_owned());
    }
    let is_left = |object: &&Value| {
        let id = object["id"].as_str().unwrap_or_default();
        let conflicts = &saved.conflicts;
        conflicts.binary_search_by(|it| it.as_str().cmp(id)).is_ok()
    };
    let objects = level["objects"].as_array().into_iter().flatten();
    let left: Vec<&Value> = objects.filter(is_left).collect();
    // What is deleted here is not in `level`.
    let deleted = count - left.len();
    let named = left.iter().take(NAMED);
    let named: Vec<String> = named
        .filter_map(|object| Some(format!("\"{}\"", object["name"].as_str()?)))
        .collect();
    let others = left.len() - named.len();
    what.extend(named);
    match others {
        0 => {}
        1 => what.push("one more object".to_owned()),
        others => what.push(format!("{others} more objects")),
    }
    match deleted {
        0 => {}
        1 => what.push("an object you deleted".to_owned()),
        deleted => what.push(format!("{deleted} objects you deleted")),
    }
    Err(format!(
        "Not saved, because another program or window changed the same files: {}. Everything \
         else is saved. To keep your version, use Save As under another name. To take theirs, \
         open the level again: your changes to these are lost then.",
        what.join(", ")
    ))
}
