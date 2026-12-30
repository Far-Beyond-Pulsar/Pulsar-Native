use crate::{Interp, Key, Side, TICKS_PER_SECOND, Tick, Value, slope_at};

/// The value of sorted `keys` at `t`; `None` with no keys. Outside the keys the
/// nearest one holds.
pub fn evaluate(keys: &[Key], t: Tick) -> Option<Value> {
    let next = keys.partition_point(|k| k.t <= t);
    if next == 0 {
        return keys.first().map(|k| k.value.clone());
    }
    let i = next - 1;
    let a = &keys[i];
    let Some(b) = keys.get(next) else {
        return Some(a.value.clone());
    };
    let (from, to) = (a.value.channels(), b.value.channels());
    if a.interp == Interp::Step || from.is_empty() || from.len() != to.len() {
        return Some(a.value.clone());
    }
    let span = (b.t - a.t) as f64;
    let x = (t - a.t) as f64 / span;
    Some(a.value.with_channels((0..from.len()).map(|c| {
        let (p0, p1) = (from[c], to[c]);
        match a.interp {
            Interp::Linear => p0 + (p1 - p0) * x,
            Interp::Ease => p0 + (p1 - p0) * x * x * (3.0 - 2.0 * x),
            _ => {
                let seconds = span / TICKS_PER_SECOND as f64;
                let m0 = slope_at(keys, i, c, Side::Leave) * seconds;
                let m1 = slope_at(keys, next, c, Side::Arrive) * seconds;
                let (x2, x3) = (x * x, x * x * x);
                p0 * (2.0 * x3 - 3.0 * x2 + 1.0)
                    + m0 * (x3 - 2.0 * x2 + x)
                    + p1 * (-2.0 * x3 + 3.0 * x2)
                    + m1 * (x3 - x2)
            }
        }
    })))
}
