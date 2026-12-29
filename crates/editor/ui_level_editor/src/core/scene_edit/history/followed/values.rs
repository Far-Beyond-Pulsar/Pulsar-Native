//! Putting a change into the JSON values of both sides of an undo step.

use std::collections::BTreeSet;

use serde_json::{Map, Value};

/// Give each of `values` what changed from `old` to `new`, key by key where all
/// are objects. Anything else, a list too, is one value. Whether this replaced
/// something in which two `values` differed.
pub(super) fn put(values: &mut [Option<Value>], old: Option<&Value>, new: Option<&Value>) -> bool {
    if old == new {
        return false;
    }
    let is_map = |it: Option<&Value>| it.is_none_or(Value::is_object);
    let all_maps = is_map(old) && is_map(new) && values.iter().all(|it| is_map(it.as_ref()));
    if !all_maps {
        let differed = matches!(&*values, [one, other] if one != other);
        values.fill(new.cloned());
        return differed;
    }
    let empty = Map::new();
    let old = old.and_then(Value::as_object).unwrap_or(&empty);
    let has_new = new.is_some();
    let new = new.and_then(Value::as_object).unwrap_or(&empty);
    let mut maps: Vec<Map<String, Value>> = Vec::with_capacity(values.len());
    for value in values.iter_mut() {
        maps.push(match value.take() {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        });
    }
    let mut replaced = false;
    let keys: BTreeSet<&String> = old.keys().chain(new.keys()).collect();
    for key in keys {
        let mut inner: Vec<_> = maps.iter_mut().map(|map| map.remove(key)).collect();
        replaced |= put(&mut inner, old.get(key), new.get(key));
        for (map, value) in maps.iter_mut().zip(inner) {
            if let Some(value) = value {
                map.insert(key.clone(), value);
            }
        }
    }
    for (value, map) in values.iter_mut().zip(maps) {
        *value = (has_new || !map.is_empty()).then_some(Value::Object(map));
    }
    replaced
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Runs [`put`] on both sides of a step.
    fn step(before: Value, after: Value, old: Value, new: Value) -> (Value, Value, bool) {
        let mut sides = [Some(before), Some(after)];
        let replaced = put(&mut sides, Some(&old), Some(&new));
        let [before, after] = sides.map(Option::unwrap);
        (before, after, replaced)
    }

    #[test]
    fn a_value_that_changed_outside_is_in_both_sides_and_others_stay() {
        let (before, after, replaced) = step(
            json!({"general": {"mass": 1, "name": "a"}, "list": [1]}),
            json!({"general": {"mass": 2, "name": "a"}, "list": [1]}),
            json!({"general": {"mass": 2, "name": "a"}, "list": [1]}),
            json!({"general": {"mass": 2, "name": "b"}, "list": [1, 2], "more": true}),
        );
        assert_eq!(
            before,
            json!({"general": {"mass": 1, "name": "b"}, "list": [1, 2], "more": true})
        );
        assert_eq!(
            after,
            json!({"general": {"mass": 2, "name": "b"}, "list": [1, 2], "more": true})
        );
        assert!(!replaced);
    }

    #[test]
    fn the_same_value_is_replaced_and_another_kind_of_value_as_a_whole() {
        let (before, after, replaced) = step(
            json!({"x": 1}),
            json!({"x": 2}),
            json!({"x": 2}),
            json!({"x": 5}),
        );
        assert_eq!(
            (before, after, replaced),
            (json!({"x": 5}), json!({"x": 5}), true)
        );
        let ball = json!({"shape": {"Ball": {"r": 1}}});
        let cube = json!({"shape": {"Cube": {"a": 3}}});
        let wide = json!({"shape": {"Ball": {"r": 9}}});
        let (before, after, replaced) = step(wide, ball.clone(), ball, cube.clone());
        assert_eq!((before, after, replaced), (cube.clone(), cube, true));
    }
}
