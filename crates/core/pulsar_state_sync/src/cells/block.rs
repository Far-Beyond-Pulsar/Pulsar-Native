//! What takes a segment from one version to another, as bytes.
//!
//! A block says which slots changed. A slot either keeps its object, whose
//! lanes are sent as steps from the baseline, or gets another one (or none),
//! whose lanes are sent as steps from the layout's rest state. Lanes go in
//! threes (position, rotation, scale) with one bit for a three that did not
//! change; a step is written in the smallest of a few widths.

use super::bits::{BitReader, BitWriter};
use super::{Layout, Snapshot, SLOTS};
use crate::wire::DecodeError;

/// Bits of a small and of a middling step.
const SMALL: u32 = 6;
const MIDDLE: u32 = 10;

fn zigzag(step: i32) -> u32 {
    ((step << 1) ^ (step >> 31)) as u32
}

fn unzigzag(value: u32) -> i32 {
    (value >> 1) as i32 ^ -((value & 1) as i32)
}

fn width(value: u32) -> u32 {
    32 - value.leading_zeros()
}

fn put_step(out: &mut BitWriter<'_>, value: u32) {
    match width(value) {
        0 => out.put(0, 2),
        1..=SMALL => {
            out.put(1, 2);
            out.put(value, SMALL);
        }
        width if width <= MIDDLE => {
            out.put(2, 2);
            out.put(value, MIDDLE);
        }
        width => {
            out.put(3, 2);
            out.put(width - 1, 5);
            out.put(value, width);
        }
    }
}

fn get_step(from: &mut BitReader<'_>) -> Result<u32, DecodeError> {
    match from.get(2)? {
        0 => Ok(0),
        1 => from.get(SMALL),
        2 => from.get(MIDDLE),
        _ => {
            let width = from.get(5)? + 1;
            from.get(width)
        }
    }
}

/// The step between two values of a lane; it wraps, so any two will do.
fn step(layout: &Layout, lane: usize, new: i32, base: i32) -> i32 {
    match layout.schema().lane(lane).wrap {
        Some(_) => layout.schema().diff(lane, i64::from(new), i64::from(base)) as i32,
        None => new.wrapping_sub(base),
    }
}

fn apply(layout: &Layout, lane: usize, base: i32, step: i32) -> i32 {
    match layout.schema().lane(lane).wrap {
        Some(_) => layout
            .schema()
            .apply(lane, i64::from(base), i64::from(step)) as i32,
        None => base.wrapping_add(step),
    }
}

fn put_lanes(out: &mut BitWriter<'_>, layout: &Layout, new: &[i32], base: &[i32]) {
    for (three, (new, base)) in new.chunks(3).zip(base.chunks(3)).enumerate() {
        out.put(u32::from(new != base), 1);
        if new != base {
            for (i, (&new, &base)) in new.iter().zip(base).enumerate() {
                put_step(out, zigzag(step(layout, three * 3 + i, new, base)));
            }
        }
    }
}

/// Step `lanes` forward by what was written.
fn get_lanes(
    from: &mut BitReader<'_>,
    layout: &Layout,
    lanes: &mut [i32],
) -> Result<(), DecodeError> {
    for (three, lanes) in lanes.chunks_mut(3).enumerate() {
        if from.get(1)? == 1 {
            for (i, lane) in lanes.iter_mut().enumerate() {
                *lane = apply(layout, three * 3 + i, *lane, unzigzag(get_step(from)?));
            }
        }
    }
    Ok(())
}

/// Append the block from `base` (`None`: from nothing) to `new`. `false`, and
/// nothing appended, when they are the same.
pub(crate) fn encode(
    layout: &Layout,
    new: &Snapshot,
    base: Option<&Snapshot>,
    out: &mut Vec<u8>,
) -> bool {
    let size = layout.lanes();
    let of = |slot: usize| slot * size..(slot + 1) * size;
    let base_id = |slot: usize| base.map_or(0, |base| base.ids[slot]);
    let mut changed = 0;
    for slot in 0..SLOTS {
        let id = new.ids[slot];
        let same = id == base_id(slot)
            && (id == 0 || base.is_some_and(|b| b.lanes[of(slot)] == new.lanes[of(slot)]));
        changed |= u32::from(!same) << slot;
    }
    if changed == 0 && base.is_some() {
        return false;
    }
    let mut bits = BitWriter::new(out);
    bits.put(changed, SLOTS as u32);
    for slot in (0..SLOTS).filter(|slot| changed >> slot & 1 == 1) {
        let id = new.ids[slot];
        match base.filter(|base| base.ids[slot] == id) {
            Some(base) => {
                bits.put(0, 1);
                put_lanes(
                    &mut bits,
                    layout,
                    &new.lanes[of(slot)],
                    &base.lanes[of(slot)],
                );
            }
            None => {
                bits.put(1, 1);
                let width = width(id);
                bits.put(width, 6);
                bits.put(id, width);
                if id != 0 {
                    put_lanes(&mut bits, layout, &new.lanes[of(slot)], layout.rest());
                }
            }
        }
    }
    bits.finish();
    true
}

/// Turn `state`, the baseline, into the new version; returns the bytes read.
/// After an error `state` is neither.
pub(crate) fn decode(
    layout: &Layout,
    bytes: &[u8],
    state: &mut Snapshot,
) -> Result<usize, DecodeError> {
    let size = layout.lanes();
    let mut bits = BitReader::new(bytes);
    let changed = bits.get(SLOTS as u32)?;
    for slot in (0..SLOTS).filter(|slot| changed >> slot & 1 == 1) {
        let lanes = &mut state.lanes[slot * size..(slot + 1) * size];
        if bits.get(1)? == 1 {
            let width = bits.get(6)?;
            if width > 32 {
                return Err(DecodeError::Invalid);
            }
            state.ids[slot] = bits.get(width)?;
            lanes.copy_from_slice(layout.rest());
            if state.ids[slot] == 0 {
                continue;
            }
        }
        get_lanes(&mut bits, layout, lanes)?;
    }
    Ok(bits.used())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Schema;

    fn layout() -> Layout {
        let rest = [0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0];
        Layout::new(Schema::transform(), 50.0, &rest)
    }

    fn noise(seed: &mut u32) -> u32 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 17;
        *seed ^= *seed << 5;
        *seed
    }

    fn random(seed: &mut u32) -> Snapshot {
        let mut state = Snapshot::empty(9);
        for slot in 0..SLOTS {
            state.ids[slot] = match noise(seed) % 4 {
                0 => 0,
                1 => noise(seed),
                _ => slot as u32 + 1,
            };
            for lane in 0..9 {
                let any = noise(seed) >> (noise(seed) % 32);
                let value = if (3..6).contains(&lane) {
                    (any % 65536) as i32
                } else {
                    any as i32
                };
                state.lanes[slot * 9 + lane] = value;
            }
        }
        state
    }

    /// The occupied slots, which are all that counts.
    fn objects(state: &Snapshot) -> Vec<(u32, Vec<i32>)> {
        (0..SLOTS)
            .filter(|&slot| state.ids[slot] != 0)
            .map(|slot| {
                (
                    state.ids[slot],
                    state.lanes[slot * 9..slot * 9 + 9].to_vec(),
                )
            })
            .collect()
    }

    #[test]
    fn any_step_arrives_exactly() {
        let layout = layout();
        let mut seed = 7;
        for _ in 0..5000 {
            let (base, new) = (random(&mut seed), random(&mut seed));
            for base in [None, Some(&base)] {
                let mut bytes = Vec::new();
                encode(&layout, &new, base, &mut bytes);
                let mut state = base.cloned().unwrap_or_else(|| Snapshot::empty(9));
                assert_eq!(decode(&layout, &bytes, &mut state), Ok(bytes.len()));
                assert_eq!(objects(&state), objects(&new));
            }
        }
    }

    #[test]
    fn nothing_is_said_when_nothing_changed() {
        let (layout, state) = (layout(), random(&mut 3));
        let mut bytes = Vec::new();
        assert!(!encode(&layout, &state, Some(&state), &mut bytes));
        assert!(bytes.is_empty());
        // From nothing an empty segment still says that it is empty.
        assert!(encode(&layout, &Snapshot::empty(9), None, &mut bytes));
        assert_eq!(bytes, [0]);
    }

    #[test]
    fn a_whole_segment_fits_one_datagram() {
        let layout = layout();
        let state = Snapshot {
            ids: [u32::MAX; SLOTS],
            lanes: vec![i32::MIN; SLOTS * 9],
        };
        let mut bytes = Vec::new();
        encode(&layout, &state, None, &mut bytes);
        assert!(bytes.len() < 450, "{}", bytes.len());
    }

    #[test]
    fn any_bytes_are_read_without_a_panic() {
        let layout = layout();
        let mut seed = 99;
        for _ in 0..20_000 {
            let bytes: Vec<u8> = (0..noise(&mut seed) % 60)
                .map(|_| noise(&mut seed) as u8)
                .collect();
            let _ = decode(&layout, &bytes, &mut Snapshot::empty(9));
        }
    }
}
