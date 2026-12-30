use crate::{Interp, Key, Side, TICKS_PER_SECOND, Tick, Value, slope_at};

/// How far a Back segment overshoots: a tenth of the way.
const BACK: f64 = 1.70158;

/// How much of the way a segment has gone at `x` of its time, for a shape that
/// does not depend on its neighbours.
fn eased(interp: Interp, x: f64) -> Option<f64> {
    let y = 1.0 - x;
    let back = |x: f64| x * x * ((BACK + 1.0) * x - BACK);
    Some(match interp {
        Interp::Linear => x,
        Interp::Ease => x * x * (3.0 - 2.0 * x),
        Interp::EaseIn => x * x * x,
        Interp::EaseOut => 1.0 - y * y * y,
        Interp::BackIn => back(x),
        Interp::BackOut => 1.0 - back(y),
        Interp::Step | Interp::Auto | Interp::User | Interp::Break => return None,
    })
}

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
    let eased = eased(a.interp, x);
    Some(a.value.with_channels((0..from.len()).map(|c| {
        let (p0, p1) = (from[c], to[c]);
        match eased {
            Some(way) => p0 + (p1 - p0) * way,
            None => {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eases_start_and_end_on_their_keys_and_overshoot_only_when_asked() {
        let at = |interp, x: i64| {
            let key = |id, t, v| Key {
                id,
                t,
                value: Value::Number(v),
                interp,
                tangents: None,
            };
            let keys = [key(1, 0, 10.0), key(2, 100, 20.0)];
            match evaluate(&keys, x) {
                Some(Value::Number(n)) => n,
                other => panic!("{other:?}"),
            }
        };
        for interp in [
            Interp::Linear,
            Interp::Ease,
            Interp::EaseIn,
            Interp::EaseOut,
            Interp::BackIn,
            Interp::BackOut,
        ] {
            assert!((at(interp, 0) - 10.0).abs() < 1e-9, "{interp:?}");
            assert_eq!(at(interp, 100), 20.0, "{interp:?}");
            assert!(
                (at(interp, 1) - 10.0).abs() < 0.6,
                "{interp:?} starts smoothly"
            );
        }
        assert!(at(Interp::EaseIn, 50) < 15.0 && at(Interp::EaseOut, 50) > 15.0);
        assert!((0..=100).all(|x| at(Interp::EaseOut, x) <= 20.0));
        assert!((0..=100).any(|x| at(Interp::BackOut, x) > 20.5));
        assert!((0..=100).any(|x| at(Interp::BackIn, x) < 9.5));
    }
}
