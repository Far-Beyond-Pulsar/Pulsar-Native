//! The edits of a list of keys. Each keeps it sorted, one key at a time.

use std::collections::BTreeSet;

use crate::tangents::tangents_of;
use crate::{Id, Interp, Key, Side, Tangents, Tick, Value};

/// Set the key at `t`, adding it as `new_id` if there is none; the id of the
/// key there. A value that cannot blend holds until the next key.
pub fn set_key(keys: &mut Vec<Key>, new_id: Id, t: Tick, value: Value) -> Id {
    match keys.binary_search_by_key(&t, |k| k.t) {
        Ok(i) => {
            keys[i].value = value;
            keys[i].id
        }
        Err(i) => {
            let interp = if value.channels().is_empty() {
                Interp::Step
            } else {
                Interp::Auto
            };
            keys.insert(
                i,
                Key {
                    id: new_id,
                    t,
                    value,
                    interp,
                    tangents: None,
                },
            );
            new_id
        }
    }
}

/// Move the keys in `ids` by `delta`, clamped to `0..=duration`. A moved key
/// replaces one it lands on.
pub fn move_keys(keys: &mut Vec<Key>, ids: &BTreeSet<Id>, delta: Tick, duration: Tick) {
    let mut moved = Vec::new();
    keys.retain(|k| {
        let selected = ids.contains(&k.id);
        if selected {
            moved.push(k.clone());
        }
        !selected
    });
    for mut key in moved {
        key.t = (key.t + delta).clamp(0, duration);
        match keys.binary_search_by_key(&key.t, |k| k.t) {
            Ok(i) => keys[i] = key,
            Err(i) => keys.insert(i, key),
        }
    }
}

/// Give the keys in `ids` the shape `interp`. A key that starts to keep
/// tangents starts with the ones it had, so nothing jumps; one that becomes
/// User again has its two sides brought into line; one that stops keeping them
/// drops them. Keys that hold no numbers only step.
pub fn set_interp(keys: &mut [Key], ids: &BTreeSet<Id>, interp: Interp) {
    // All read before any changes: an auto slope depends on neighbours.
    let seeded: Vec<(usize, Option<Tangents>)> = keys
        .iter()
        .enumerate()
        .filter(|(_, k)| ids.contains(&k.id))
        .map(|(i, k)| {
            let tangents = (interp.keeps_tangents() && !k.value.channels().is_empty()).then(|| {
                let mut t = tangents_of(keys, i);
                if interp == Interp::User {
                    t.arrive = t.leave.clone();
                }
                t
            });
            (i, tangents)
        })
        .collect();
    for (i, tangents) in seeded {
        keys[i].interp = interp;
        keys[i].tangents = tangents.map(Box::new);
    }
}

/// Set the slope of channel `channel` on `side` of key `id`, a second. An Auto
/// (or other) key becomes a User one, which keeps both sides in one line; a
/// Break key changes only the side named. Returns whether there was such a key
/// and channel.
pub fn set_tangent(keys: &mut [Key], id: Id, channel: usize, side: Side, slope: f64) -> bool {
    if !slope.is_finite() {
        return false;
    }
    let Some(i) = keys.iter().position(|k| k.id == id) else {
        return false;
    };
    if channel >= keys[i].value.channels().len() {
        return false;
    }
    let mut tangents = tangents_of(keys, i);
    let broken = keys[i].interp == Interp::Break;
    if !broken {
        keys[i].interp = Interp::User;
    }
    if !broken || side == Side::Arrive {
        tangents.arrive[channel] = slope;
    }
    if !broken || side == Side::Leave {
        tangents.leave[channel] = slope;
    }
    keys[i].tangents = Some(Box::new(tangents));
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TICKS_PER_SECOND, evaluate};

    fn ramp() -> Vec<Key> {
        let mut keys = Vec::new();
        for (id, (t, v)) in [(2, 4.0), (0, 0.0), (1, 1.0)].into_iter().enumerate() {
            set_key(
                &mut keys,
                id as Id + 1,
                t * TICKS_PER_SECOND,
                Value::Number(v),
            );
        }
        keys
    }

    #[test]
    fn keys_stay_sorted_and_one_at_a_time() {
        let mut keys = ramp();
        assert!(keys.is_sorted_by_key(|k| k.t));
        let kept = set_key(&mut keys, 9, 0, Value::Number(7.0));
        assert_eq!((kept, keys.len()), (2, 3));
        move_keys(
            &mut keys,
            &[2].into(),
            TICKS_PER_SECOND,
            10 * TICKS_PER_SECOND,
        );
        assert_eq!(keys.iter().map(|k| k.id).collect::<Vec<_>>(), [2, 1]);
        move_keys(&mut keys, &[1].into(), -99 * TICKS_PER_SECOND, 10);
        assert_eq!(keys[0].t, 0);
    }

    #[test]
    fn a_curve_goes_through_its_keys_and_holds_outside_them() {
        let mut keys = ramp();
        for interp in [Interp::Step, Interp::Linear, Interp::Auto, Interp::Ease] {
            set_interp(&mut keys, &[1, 2, 3].into(), interp);
            for (seconds, v) in [(-1, 0.0), (0, 0.0), (1, 1.0), (2, 4.0), (9, 4.0)] {
                let at = evaluate(&keys, seconds * TICKS_PER_SECOND);
                assert_eq!(at, Some(Value::Number(v)), "{interp:?} at {seconds}");
            }
        }
        assert_eq!(evaluate(&[], 0), None);
    }
}
