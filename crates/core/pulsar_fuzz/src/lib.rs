//! Damaged copies of valid files, for tests that a file reader refuses them
//! without crashing. The damage is the same on every run, so a failure
//! reproduces.

use std::panic::{catch_unwind, AssertUnwindSafe};

use serde_json::{json, Value};

/// Lengths, counts and offsets that arithmetic on them gets wrong.
const AWKWARD: [u64; 8] = [
    0,
    1,
    0x7f,
    0xffff,
    0x7fff_ffff,
    0xffff_ffff,
    1 << 62,
    u64::MAX,
];

/// A small repeatable generator (`SplitMix64`).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Damaged copies of `valid`: cut short at many places, each of the first bytes
/// and `random` others overwritten with awkward 4 and 8 byte numbers, and
/// `random` copies with a few bytes flipped, a run repeated or a run removed.
pub fn bytes(valid: &[u8], random: usize) -> Vec<Vec<u8>> {
    let mut rng = Rng(valid.len() as u64);
    let len = valid.len();
    let mut out = vec![Vec::new()];
    // Every length of a header, then evenly through the rest.
    let step = (len / 256).max(1);
    out.extend(
        (0..len.min(128))
            .chain((128..len).step_by(step))
            .map(|cut| valid[..cut].to_vec()),
    );
    let places: Vec<usize> = (0..len.min(96))
        .chain((0..random).map(|_| rng.below(len)))
        .collect();
    for at in places {
        let value = AWKWARD[rng.below(AWKWARD.len())].to_le_bytes();
        for width in [4, 8] {
            let mut copy = valid.to_vec();
            let end = (at + width).min(len);
            copy[at..end].copy_from_slice(&value[..end - at]);
            out.push(copy);
        }
    }
    for _ in 0..random {
        let mut copy = valid.to_vec();
        if len == 0 {
            break;
        }
        let at = rng.below(len);
        let run = (rng.below(64) + 1).min(len - at);
        match rng.below(3) {
            0 => {
                for _ in 0..=rng.below(4) {
                    let at = rng.below(len);
                    copy[at] ^= 1 << rng.below(8);
                }
            }
            1 => {
                copy.drain(at..at + run);
            }
            _ => {
                let repeat = copy[at..at + run].to_vec();
                copy.splice(at..at, repeat);
            }
        }
        out.push(copy);
    }
    out
}

/// Damaged copies of the JSON document `valid`: each value in it, one at a
/// time, replaced by values of other types and by awkward numbers, or removed,
/// and each array given its first element twice.
///
/// # Panics
///
/// When `valid` is not JSON.
#[must_use]
pub fn json(valid: &[u8]) -> Vec<Vec<u8>> {
    let document: Value = serde_json::from_slice(valid).expect("the valid file is JSON");
    let mut paths = Vec::new();
    walk(&document, &mut Vec::new(), &mut paths);
    let stand_ins = [
        json!(null),
        json!(true),
        json!(0),
        json!(-1),
        json!(1),
        json!(0.5),
        json!(-2_147_483_648_i64),
        json!(2_147_483_647),
        json!(4_294_967_295_u64),
        json!(u64::MAX),
        json!(1e300),
        json!(""),
        json!("\u{0}é../"),
        json!([]),
        json!({}),
    ];
    let mut out = Vec::new();
    for path in &paths {
        let pointer = pointer(path);
        for stand_in in &stand_ins {
            let mut copy = document.clone();
            *copy.pointer_mut(&pointer).expect("a walked path") = stand_in.clone();
            out.push(copy.to_string().into_bytes());
        }
        if let Some((last, parent)) = path.split_last() {
            let mut copy = document.clone();
            match copy.pointer_mut(&self::pointer(parent)) {
                Some(Value::Object(map)) => {
                    map.remove(last);
                }
                Some(Value::Array(list)) => {
                    list.remove(last.parse().expect("an index"));
                }
                _ => continue,
            }
            out.push(copy.to_string().into_bytes());
        }
        let mut copy = document.clone();
        if let Some(Value::Array(list)) = copy.pointer_mut(&pointer) {
            if let Some(first) = list.first().cloned() {
                list.push(first);
                out.push(copy.to_string().into_bytes());
            }
        }
    }
    out
}

/// Every value of `value`, as its path. Only the first few elements of a long
/// array: the rest are read the same way.
fn walk(value: &Value, at: &mut Vec<String>, out: &mut Vec<Vec<String>>) {
    out.push(at.clone());
    let children: Vec<(String, &Value)> = match value {
        Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v)).collect(),
        Value::Array(list) => list
            .iter()
            .take(3)
            .enumerate()
            .map(|(i, v)| (i.to_string(), v))
            .collect(),
        _ => return,
    };
    for (key, child) in children {
        at.push(key);
        walk(child, at, out);
        at.pop();
    }
}

fn pointer(path: &[String]) -> String {
    path.iter()
        .map(|part| format!("/{}", part.replace('~', "~0").replace('/', "~1")))
        .collect()
}

/// Gives every damaged file to `read`, which may refuse it or not.
///
/// # Panics
///
/// When `read` panics, naming the file that made it.
pub fn survives(damaged: &[Vec<u8>], mut read: impl FnMut(&[u8])) {
    for (index, file) in damaged.iter().enumerate() {
        if catch_unwind(AssertUnwindSafe(|| read(file))).is_err() {
            let start = &file[..file.len().min(2048)];
            panic!(
                "the reader panicked on damaged file {index} of {} bytes: {:?}",
                file.len(),
                String::from_utf8_lossy(start)
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn damage_is_the_same_on_every_run_and_reaches_every_value() {
        let valid = br#"{"size":[4,4],"name":"a"}"#;
        assert_eq!(bytes(valid, 8), bytes(valid, 8));
        let damaged: Vec<Value> = json(valid)
            .iter()
            .map(|file| serde_json::from_slice(file).unwrap())
            .collect();
        assert!(damaged.contains(&json!({"name": "a"})));
        assert!(damaged.contains(&json!({"name": "a", "size": [4, -1]})));
    }

    #[test]
    #[should_panic(expected = "the reader panicked on damaged file 1")]
    fn a_panic_names_the_file() {
        survives(&[vec![0], Vec::new()], |file| {
            let _ = file[0];
        });
    }
}
