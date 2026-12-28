//! Frames that drew with every pipeline they asked for (include this file with
//! `#[path]`). Pipelines compile beside the frames, which draw without the ones
//! that are not there yet, so a count of frames alone says nothing about what is
//! on them: a driver without a shader cache takes seconds for a pipeline.

use std::time::{Duration, Instant};

/// How long the pipelines may take to compile.
const PATIENCE: Duration = Duration::from_secs(270);

/// Runs `frame` until `frames` in a row drew with every pipeline they asked for.
/// It gets the number of frames in the row so far: 0 again after a frame that
/// asked for a pipeline, and `frames - 1` for the last one.
///
/// Compiles are counted for the whole process: run tests that use this one at a
/// time, or each waits for the others' pipelines too.
///
/// # Panics
///
/// When pipelines still compile after [`PATIENCE`].
pub fn settled_frames(frames: usize, mut frame: impl FnMut(usize)) {
    let start = Instant::now();
    let mut row = 0;
    while row < frames {
        while helio_core::compile::in_flight() > 0 {
            assert!(
                start.elapsed() < PATIENCE,
                "pipelines still compile after {PATIENCE:?}"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        // A frame can ask for a pipeline that is built before the frame ends,
        // having drawn without it.
        let asked = helio_core::compile::started();
        frame(row);
        row = if helio_core::compile::started() == asked {
            row + 1
        } else {
            0
        };
        assert!(
            row > 0 || start.elapsed() < PATIENCE,
            "frames still ask for new pipelines after {PATIENCE:?}"
        );
    }
}
