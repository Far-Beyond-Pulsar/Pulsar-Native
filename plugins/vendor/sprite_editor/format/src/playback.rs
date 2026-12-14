//! Which frame a tag shows at a time. The editor's preview and the runtime
//! animator share this, so the preview is what the game plays.

use crate::{Direction, Sprite, Tag};

/// The frame indices a tag plays through in one pass, in order (ping-pong
/// directions include the way back, without repeating the turning frames).
pub fn sequence(tag_from: usize, tag_to: usize, direction: Direction) -> Vec<usize> {
    let (a, b) = (tag_from.min(tag_to), tag_from.max(tag_to));
    let fwd: Vec<usize> = (a..=b).collect();
    let rev: Vec<usize> = (a..=b).rev().collect();
    let ping = |first: &[usize], back: &[usize]| {
        let mut v = first.to_vec();
        if back.len() > 2 {
            v.extend_from_slice(&back[1..back.len() - 1]);
        }
        v
    };
    match direction {
        Direction::Forward => fwd,
        Direction::Reverse => rev,
        Direction::PingPong => ping(&fwd, &rev),
        Direction::PingPongReverse => ping(&rev, &fwd),
    }
}

/// The result of asking for a frame at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub frame: usize,
    /// A finite tag has played its repeats; `frame` is its last.
    pub finished: bool,
}

/// The frame shown `t_ms` after the animation started. `tag: None` plays the
/// whole sprite forward forever.
pub fn frame_at(sprite: &Sprite, tag: Option<&Tag>, t_ms: f64) -> At {
    let (seq, repeat) = match tag {
        Some(t) => {
            let last = sprite.frames.len() - 1;
            (
                sequence(t.from.min(last), t.to.min(last), t.direction),
                t.repeat,
            )
        }
        None => ((0..sprite.frames.len()).collect(), 0),
    };
    let pass: f64 = seq
        .iter()
        .map(|&f| sprite.frames[f].duration_ms.max(1) as f64)
        .sum();
    if pass <= 0.0 || t_ms < 0.0 {
        return At {
            frame: seq[0],
            finished: false,
        };
    }
    let passes_done = (t_ms / pass).floor();
    if repeat > 0 && passes_done >= repeat as f64 {
        return At {
            frame: *seq.last().unwrap(),
            finished: true,
        };
    }
    let mut rem = t_ms - passes_done * pass;
    for &f in &seq {
        let d = sprite.frames[f].duration_ms.max(1) as f64;
        if rem < d {
            return At {
                frame: f,
                finished: false,
            };
        }
        rem -= d;
    }
    At {
        frame: *seq.last().unwrap(),
        finished: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn four() -> Sprite {
        let mut s = Sprite::new(2, 2).unwrap();
        for _ in 0..3 {
            s.add_frame(s.frames.len() - 1);
        }
        s
    }

    #[test]
    fn ping_pong_does_not_repeat_the_turns() {
        assert_eq!(sequence(0, 3, Direction::PingPong), vec![0, 1, 2, 3, 2, 1]);
        assert_eq!(sequence(0, 1, Direction::PingPong), vec![0, 1]);
        assert_eq!(
            sequence(0, 3, Direction::PingPongReverse),
            vec![3, 2, 1, 0, 1, 2]
        );
    }

    #[test]
    fn untagged_plays_all_and_loops() {
        let s = four();
        assert_eq!(frame_at(&s, None, 0.0).frame, 0);
        assert_eq!(frame_at(&s, None, 150.0).frame, 1);
        assert_eq!(frame_at(&s, None, 450.0).frame, 0);
    }

    #[test]
    fn finite_tag_finishes_on_last_frame() {
        let mut s = four();
        s.add_tag(1, 2);
        s.tags[0].repeat = 2;
        let tag = s.tags[0].clone();
        assert_eq!(
            frame_at(&s, Some(&tag), 0.0),
            At {
                frame: 1,
                finished: false
            }
        );
        assert_eq!(frame_at(&s, Some(&tag), 100.0).frame, 2);
        assert_eq!(frame_at(&s, Some(&tag), 200.0).frame, 1);
        assert_eq!(
            frame_at(&s, Some(&tag), 400.0),
            At {
                frame: 2,
                finished: true
            }
        );
    }
}
