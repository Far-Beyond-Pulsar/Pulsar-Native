//! Keys that put siblings in order. A key is text between two others, so an
//! object that is put somewhere changes its own file and no sibling's.

const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
/// Digits of a key that is put after all others: enough for 1.6 million of them
/// before keys grow.
const WIDTH: usize = 5;
/// How far apart those are. Leaves 35 keys between two neighbours before a key
/// grows.
const STEP: u64 = 36;

fn digit(byte: u8) -> Option<usize> {
    DIGITS.iter().position(|digit| *digit == byte)
}

/// Whether there is a key before it, and between it and any other.
fn is_key(key: &str) -> bool {
    !key.is_empty() && !key.ends_with('0') && key.bytes().all(|byte| digit(byte).is_some())
}

/// The digit of `key` at `at`; 0 after its end.
fn at(key: &str, at: usize) -> usize {
    key.as_bytes()
        .get(at)
        .and_then(|byte| digit(*byte))
        .unwrap_or(0)
}

/// A key after `low` (all keys are after "") and before `high`, if any.
fn between(low: &str, high: Option<&str>) -> String {
    if high.is_none() {
        let first = (0..WIDTH).fold(0, |sum, place| sum * 36 + at(low, place) as u64);
        let mut next = first + STEP;
        if next < 36_u64.pow(WIDTH as u32) {
            let mut key = [b'0'; WIDTH];
            for place in key.iter_mut().rev() {
                *place = DIGITS[(next % 36) as usize];
                next /= 36;
            }
            let key = String::from_utf8_lossy(&key);
            return key.trim_end_matches('0').to_owned();
        }
    }
    let mut key = String::new();
    let mut high = high;
    for place in 0.. {
        let from = at(low, place);
        let to = high.map_or(36, |high| at(high, place));
        if to > from + 1 {
            key.push(DIGITS[(from + to) / 2] as char);
            break;
        }
        key.push(DIGITS[from] as char);
        if to > from {
            high = None;
        }
    }
    key
}

/// `count` keys between `low` and `high`, in order.
fn spread(low: &str, high: Option<&str>, count: usize, out: &mut Vec<String>) {
    let Some(high) = high else {
        let mut last = low.to_owned();
        for _ in 0..count {
            last = between(&last, None);
            out.push(last.clone());
        }
        return;
    };
    if count == 0 {
        return;
    }
    let middle = between(low, Some(high));
    spread(low, Some(&middle), count / 2, out);
    out.push(middle.clone());
    spread(&middle, Some(high), count - count / 2 - 1, out);
}

/// Where a sibling is: its key and, among equal keys, its id.
type At<'a> = (&'a str, &'a str);

/// A key for each of `siblings` (id and the key it has), so that they are in
/// this order. As few as possible get another key than they have.
///
/// A sibling whose place `is_fixed` keeps its key: its file is not written.
/// There is no key between two of them that have the same one, so what is
/// between those in `siblings` comes after both.
pub(crate) fn assign(
    siblings: &[(&str, Option<&str>)],
    is_fixed: impl Fn(usize) -> bool,
) -> Vec<String> {
    let mut keys = vec![String::new(); siblings.len()];
    // What is not fixed since the last fixed one, which is at `low`.
    let mut open: Vec<usize> = Vec::new();
    let mut low: At = ("", "");
    for place in 0..=siblings.len() {
        let mut high = None;
        if let Some((id, key)) = siblings.get(place) {
            if !is_fixed(place) {
                open.push(place);
                continue;
            }
            let key = key.unwrap_or_default();
            key.clone_into(&mut keys[place]);
            // Nothing is sure to fit before or after what is no key.
            if !is_key(key) {
                continue;
            }
            high = Some((key, *id));
        }
        let here: Vec<_> = open.iter().map(|place| siblings[*place]).collect();
        if let Some(found) = assign_between(&here, low, high) {
            for (place, key) in open.drain(..).zip(found) {
                keys[place] = key;
            }
        }
        low = low.max(high.unwrap_or_default());
    }
    keys
}

/// Keys for `siblings`, in this order, that put them after `low` and before
/// `high`, if any. `None`: there is no room for them.
fn assign_between(
    siblings: &[(&str, Option<&str>)],
    low: At,
    high: Option<At>,
) -> Option<Vec<String>> {
    let mut usable = with_keys(siblings, |at| low < at && high.is_none_or(|high| at < high));
    let mut kept = longest_run(&usable);
    if let Some(high) = high.filter(|_| kept.len() < siblings.len()) {
        if high.0 <= low.0 {
            return None;
        }
        // One with the key of `high` would leave no room for others after it.
        usable = with_keys(siblings, |at| low < at && at.0 < high.0);
        kept = longest_run(&usable);
    }
    let siblings = usable;
    let mut keys = Vec::with_capacity(siblings.len());
    let mut low = low.0.to_owned();
    let mut kept = kept.into_iter().peekable();
    while keys.len() < siblings.len() {
        // The next one that keeps its key, unless there is no room before it.
        let start = keys.len();
        let next = loop {
            let Some(place) = kept.peek().copied() else {
                break None;
            };
            let key = siblings[place].1.unwrap_or_default();
            if place == start || low.as_str() < key {
                break Some((place, key));
            }
            kept.next();
        };
        match next {
            Some((place, key)) => {
                spread(&low, Some(key), place - start, &mut keys);
                keys.push(key.to_owned());
                key.clone_into(&mut low);
                kept.next();
            }
            None => {
                let high = high.map(|high| high.0);
                spread(&low, high, siblings.len() - start, &mut keys);
            }
        }
    }
    Some(keys)
}

/// `siblings`, each with its key only when that `is_inside`.
fn with_keys<'a>(
    siblings: &[(&'a str, Option<&'a str>)],
    is_inside: impl Fn(At) -> bool,
) -> Vec<(&'a str, Option<&'a str>)> {
    let of = |(id, key): &(&'a str, Option<&'a str>)| {
        let key = key.filter(|key| is_inside((*key, *id)));
        (*id, key)
    };
    siblings.iter().map(of).collect()
}

/// The places of the longest run of `siblings` that are in order by the keys
/// they have.
fn longest_run(siblings: &[(&str, Option<&str>)]) -> Vec<usize> {
    let of = |place: usize| (siblings[place].1.unwrap_or_default(), siblings[place].0);
    // `ends[n]`: where the run of `n + 1` ends that ends lowest.
    let mut ends: Vec<usize> = Vec::new();
    let mut before = vec![None; siblings.len()];
    for place in 0..siblings.len() {
        if !siblings[place].1.is_some_and(is_key) {
            continue;
        }
        let length = ends.partition_point(|end| of(*end) < of(place));
        before[place] = length.checked_sub(1).map(|shorter| ends[shorter]);
        if length == ends.len() {
            ends.push(place);
        } else {
            ends[length] = place;
        }
    }
    let mut run = Vec::with_capacity(ends.len());
    let mut next = ends.last().copied();
    while let Some(place) = next {
        run.push(place);
        next = before[place];
    }
    run.reverse();
    run
}

#[cfg(test)]
mod tests {
    use super::*;

    /// None of them is fixed.
    fn assign(siblings: &[(&str, Option<&str>)]) -> Vec<String> {
        super::assign(siblings, |_| false)
    }

    fn in_order(ids: &[&str], keys: &[String]) {
        assert_eq!(ids.len(), keys.len());
        let pairs: Vec<_> = keys.iter().zip(ids).collect();
        assert!(pairs.windows(2).all(|two| two[0] < two[1]), "{pairs:?}");
        assert!(keys.iter().all(|key| is_key(key)), "{keys:?}");
    }

    #[test]
    fn there_is_always_a_key_between() {
        let mut state = 7_u64;
        let mut keys = vec![between("", None)];
        for _ in 0..3000 {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            let place = (state >> 33) as usize % (keys.len() + 1);
            let low = place.checked_sub(1).map_or("", |at| keys[at].as_str());
            let key = between(low, keys.get(place).map(String::as_str));
            assert!(is_key(&key) && key.as_str() > low, "{low} {key}");
            assert!(keys.get(place).is_none_or(|high| key < *high));
            keys.insert(place, key);
        }
    }

    #[test]
    fn many_at_the_end_stay_short() {
        let ids: Vec<String> = (0..200_000).map(|n| format!("{n:06}")).collect();
        let siblings: Vec<_> = ids.iter().map(|id| (id.as_str(), None)).collect();
        let keys = assign(&siblings);
        assert!(keys.windows(2).all(|two| two[0] < two[1]));
        assert!(keys.iter().all(|key| key.len() <= WIDTH));
    }

    #[test]
    fn one_that_moves_is_the_only_one_with_a_new_key() {
        let ids = ["a", "b", "c", "d", "e"];
        let keys = assign(&ids.map(|id| (id, None)));
        in_order(&ids, &keys);
        let same: Vec<_> = ids
            .iter()
            .zip(&keys)
            .map(|(id, key)| (*id, Some(key.as_str())))
            .collect();
        assert_eq!(assign(&same), keys, "nothing changed");
        // "e" goes between "a" and "b".
        let moved = [same[0], same[4], same[1], same[2], same[3]];
        let after = assign(&moved);
        in_order(&["a", "e", "b", "c", "d"], &after);
        assert_eq!(
            [&after[0], &after[2], &after[3], &after[4]],
            [&keys[0], &keys[1], &keys[2], &keys[3]]
        );
    }

    /// Two branches put an object in the same place.
    #[test]
    fn equal_keys_stay_until_something_goes_between() {
        let same = [("a", Some("5")), ("b", Some("5")), ("c", Some("7"))];
        assert_eq!(assign(&same), ["5", "5", "7"]);
        let between = [
            ("a", Some("5")),
            ("n", None),
            ("b", Some("5")),
            ("c", Some("7")),
        ];
        let keys = assign(&between);
        in_order(&["a", "n", "b", "c"], &keys);
        assert_eq!((keys[0].as_str(), keys[3].as_str()), ("5", "7"));
        // What is no key is replaced.
        in_order(&["a", "b"], &assign(&[("a", Some("50")), ("b", Some("X"))]));
    }

    #[test]
    fn others_go_around_a_fixed_one() {
        let swapped = [("c", Some("3")), ("b", Some("2")), ("a", Some("1"))];
        let keys = super::assign(&swapped, |place| place == 1);
        in_order(&["c", "b", "a"], &keys);
        assert_eq!(keys[1], "2");
        // One of them can keep its key.
        let moved = [("c", Some("3")), ("a", Some("1")), ("b", Some("2"))];
        let keys = super::assign(&moved, |place| place == 2);
        in_order(&["c", "a", "b"], &keys);
        assert_eq!(keys[1..], ["1", "2"]);
        // One with the key of the fixed one makes room for a new one.
        let equal = [("a", Some("5")), ("n", None), ("b", Some("5"))];
        let keys = super::assign(&equal, |place| place == 2);
        in_order(&["a", "n", "b"], &keys);
        assert_eq!(keys[2], "5");
    }

    /// Any order of those that are not fixed can be written.
    #[test]
    fn random_moves_around_fixed_ones() {
        let mut state = 7_u64;
        let mut below = |end: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 33) as usize % end
        };
        let mut ids = ["a", "b", "c", "d", "e", "f", "g", "h"];
        let mut keys = assign(&ids.map(|id| (id, None)));
        for _ in 0..2000 {
            let fixed: Vec<bool> = ids.iter().map(|_| below(3) == 0).collect();
            for one in 0..ids.len() {
                let other = below(ids.len());
                if !fixed[one] && !fixed[other] {
                    ids.swap(one, other);
                    keys.swap(one, other);
                }
            }
            let siblings: Vec<_> = ids
                .iter()
                .zip(&keys)
                .map(|(id, key)| (*id, Some(key.as_str())))
                .collect();
            let after = super::assign(&siblings, |place| fixed[place]);
            in_order(&ids, &after);
            for place in (0..ids.len()).filter(|place| fixed[*place]) {
                assert_eq!(after[place], keys[place]);
            }
            keys = after;
        }
    }

    #[test]
    fn what_is_between_equal_fixed_ones_goes_after_them() {
        let siblings = [
            ("a", Some("5")),
            ("n", None),
            ("b", Some("5")),
            ("m", None),
            ("c", Some("7")),
        ];
        let keys = super::assign(&siblings, |place| place % 2 == 0);
        let [a, n, b, m, c] = <[String; 5]>::try_from(keys).unwrap();
        in_order(&["a", "b", "n", "m", "c"], &[a, b, n, m, c]);
    }
}
