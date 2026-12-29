//! Offline movie rendering, without the renderer.
//!
//! A movie is rendered by a game process of its own
//! (`<game> --render-movie <job.json>`), with a renderer and no window. It
//! loads the job's level, asks a [`MovieDriver`] for the length, and for each
//! frame puts the world at that frame's time, draws it until it is final and
//! writes it. Time is the frame number over the frame rate, never a clock.
//!
//! - [`MovieJob`]: what to render ([`job`]).
//! - [`MovieDriver`]: what moves the world; a plugin registers one
//!   ([`MovieDriverRegistration`], [`driver`]).
//! - [`ImageSequence`]: the files, written so that a run can be resumed
//!   ([`sequence`]).
//! - [`Progress`]: the lines the process prints for whoever launched it
//!   ([`progress`]).

pub mod driver;
pub mod job;
pub mod progress;
pub mod sequence;

pub use driver::{MovieDriver, MovieDriverRegistration, Pose};
pub use job::{FrameRate, MovieJob};
pub use progress::Progress;
pub use sequence::ImageSequence;
