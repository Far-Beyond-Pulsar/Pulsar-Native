//! The game Play is running, however it is hosted: in the editor's own
//! process ([`EditorGame`], a project whose gameplay is scripts) or as the
//! project's compiled library ([`PieHost`], native gameplay). It is made,
//! used and dropped on its own thread (`game_thread`).
//!
//! A panic of an in-editor game stops it and is reported; it never unwinds
//! into the editor (the library form catches its panics at its boundary).

use std::panic::{catch_unwind, AssertUnwindSafe};

use engine_backend::services::PieHost;
use engine_backend::subsystems::render::camera_flight::CameraFlight;
use pulsar_events::gamma::ffi::ForeignBus;
use pulsar_pie_abi::{control, InputEvent};

use crate::play_game::EditorGame;

pub(super) enum RunningGame {
    Library(Box<PieHost>),
    Editor(Box<EditorHosted>),
}

/// An in-editor game with its event hub published for editor plugins.
pub(super) struct EditorHosted {
    /// `None` once it panicked.
    game: Option<Box<dyn EditorGame>>,
    session_bus: Option<ForeignBus>,
}

impl EditorHosted {
    pub(super) fn new(game: Box<dyn EditorGame>) -> Self {
        // SAFETY: a fresh export of the game's hub, whose reference is ours.
        let session_bus = match unsafe { ForeignBus::from_raw(game.export_event_bus()) } {
            Ok(bus) => {
                pulsar_events::announce_session_started(&bus);
                Some(bus)
            }
            Err(error) => {
                tracing::warn!("PiE: the game's event bus was not published: {error:?}");
                None
            }
        };
        Self {
            game: Some(game),
            session_bus,
        }
    }

    /// Run `work` on the game; a panic ends the game.
    fn with<T>(&mut self, what: &str, work: impl FnOnce(&mut dyn EditorGame) -> T) -> Option<T> {
        let game = self.game.as_mut()?;
        let value = contained(what, || work(game.as_mut()));
        if value.is_none() {
            self.stop();
        }
        value
    }

    fn stop(&mut self) {
        // Plugins drop their handles onto the game's hub first.
        if let Some(bus) = self.session_bus.take() {
            pulsar_events::announce_session_stopping();
            drop(bus);
        }
        if let Some(game) = self.game.take() {
            if catch_unwind(AssertUnwindSafe(|| drop(game))).is_err() {
                tracing::error!("PiE: the game panicked while shutting down");
            }
        }
    }
}

/// Run `work` of the game; `None` when it panicked.
fn contained<T>(what: &str, work: impl FnOnce() -> T) -> Option<T> {
    catch_unwind(AssertUnwindSafe(work))
        .map_err(|_| tracing::error!("PiE: the game panicked during {what}; it is stopped"))
        .ok()
}

impl Drop for EditorHosted {
    fn drop(&mut self) {
        self.stop();
    }
}

impl RunningGame {
    pub(super) fn is_in_editor(&self) -> bool {
        matches!(self, Self::Editor(_))
    }

    pub(super) fn stop(&mut self) {
        match self {
            Self::Library(host) => host.stop(),
            Self::Editor(host) => host.stop(),
        }
    }

    pub(super) fn tick(&mut self, dt: f32) {
        match self {
            Self::Library(host) => host.tick(dt),
            // The game's tick loop keeps its own clock.
            Self::Editor(host) => {
                host.with("a frame", |game| game.tick());
            }
        }
    }

    pub(super) fn resize(&mut self, width: u32, height: u32) {
        match self {
            Self::Library(host) => host.resize(width, height),
            Self::Editor(host) => {
                host.with("a resize", |game| game.resize(width, height));
            }
        }
    }

    /// Draw an in-editor game's frame into its own picture, on this thread
    /// (a library draws in its tick).
    pub(super) fn draw_offscreen(&mut self, width: u32, height: u32) {
        if let Self::Editor(host) = self {
            host.with("a screenshot frame", |game| {
                game.draw_offscreen(width, height)
            });
        }
    }

    /// Fly an in-editor game's free camera (`viewport_flight`). A library
    /// has its own copy of the engine, which a flight does not reach.
    pub(super) fn fly(&mut self, flight: CameraFlight, paced_hz: f32) {
        match self {
            Self::Library(_) => flight.refuse(
                "camera flights are not supported for a game built as a library (a project with \
                 native gameplay code); fly a project whose gameplay is scripts"
                    .into(),
            ),
            Self::Editor(host) => {
                host.with("a camera flight", |game| game.fly(flight, paced_hz));
            }
        }
    }

    pub(super) fn input(&mut self, event: &InputEvent) {
        match self {
            Self::Library(host) => host.input(event),
            Self::Editor(host) => {
                host.with("input", |game| game.input(event));
            }
        }
    }

    /// Forward an asset change. An in-editor game hears the editor's asset
    /// bus itself (forwarding would publish it there again, which the editor
    /// would forward again).
    pub(super) fn asset_updated(&mut self, event: &plugin_editor_api::AssetUpdated) {
        if let Self::Library(host) = self {
            host.asset_updated(event);
        }
    }

    pub(super) fn pause(&mut self) -> bool {
        match self {
            Self::Library(host) => host.pause(),
            Self::Editor(host) => host
                .with("pause", |game| game.control(control::PAUSE, 0) == 1)
                .unwrap_or(false),
        }
    }

    pub(super) fn resume(&mut self) -> bool {
        match self {
            Self::Library(host) => host.resume(),
            Self::Editor(host) => host
                .with("resume", |game| game.control(control::RESUME, 0) == 1)
                .unwrap_or(false),
        }
    }

    pub(super) fn step(&mut self, frames: u32) -> bool {
        match self {
            Self::Library(host) => host.step(frames),
            Self::Editor(host) => host
                .with("step", |game| {
                    game.control(control::STEP, u64::from(frames)) == 1
                })
                .unwrap_or(false),
        }
    }

    /// Whether a tick also draws; off while nothing shows the game.
    pub(super) fn set_drawing(&mut self, drawing: bool) {
        match self {
            Self::Library(host) => {
                host.set_drawing(drawing);
            }
            Self::Editor(host) => {
                host.with("a drawing change", |game| {
                    game.control(control::SET_DRAWING, u64::from(drawing))
                });
            }
        }
    }

    pub(super) fn is_paused(&self) -> Option<bool> {
        match self {
            Self::Library(host) => host.is_paused(),
            Self::Editor(host) => host.game.as_ref().map(|game| game.is_paused()),
        }
    }

    /// Whether the game asked to quit, or can no longer run.
    pub(super) fn quit_requested(&self) -> bool {
        match self {
            Self::Library(host) => host.quit_requested(),
            Self::Editor(host) => host.game.as_ref().is_none_or(|game| game.quit_requested()),
        }
    }

    /// Why an in-editor game can no longer be drawn. A library draws in its
    /// tick and catches its own panics.
    pub(super) fn draw_failure(&self) -> Option<String> {
        match self {
            Self::Library(_) => None,
            Self::Editor(host) => host.game.as_ref().and_then(|game| game.draw_failure()),
        }
    }

    /// Ask the game a [`pulsar_game_link::query::Request`] in JSON. A panic of
    /// the request fails it, not the game: a read changes nothing, and a
    /// method's own panic is caught where it is called, as a script's is.
    pub(super) fn request(&self, request: &str) -> Result<serde_json::Value, String> {
        let answer = match self {
            Self::Library(host) => host.request(request).ok_or(
                "the game did not answer: the request failed (see logs_query; a method that \
                 was called may have run), or the game was built before it could be asked \
                 (press Stop, then Play)",
            )?,
            Self::Editor(host) => {
                let game = host.game.as_ref().ok_or("the game has ended")?;
                catch_unwind(AssertUnwindSafe(|| game.request(request)))
                    .map_err(|_| "asking the game failed (a method that was called may have run)")?
            }
        };
        let mut answer: serde_json::Value = serde_json::from_str(&answer)
            .map_err(|error| format!("the game's answer is unreadable: {error}"))?;
        match answer.get("error").and_then(serde_json::Value::as_str) {
            Some(error) => Err(error.to_owned()),
            None => Ok(answer["ok"].take()),
        }
    }

    /// An in-editor game that panicked and was stopped.
    pub(super) fn has_crashed(&self) -> bool {
        matches!(self, Self::Editor(host) if host.game.is_none())
    }

    pub(super) fn has_simulation_control(&self) -> bool {
        match self {
            Self::Library(host) => host.has_simulation_control(),
            Self::Editor(_) => true,
        }
    }

    pub(super) fn take_problems(&mut self) -> Vec<pulsar_events::ScriptProblem> {
        match self {
            Self::Library(host) => host.take_problems(),
            Self::Editor(host) => host
                .with("reporting problems", |game| game.take_problems())
                .unwrap_or_default(),
        }
    }

    pub(super) fn events_snapshot(&self) -> Option<pulsar_events::EventsSnapshot> {
        match self {
            Self::Library(host) => host.events_snapshot(),
            Self::Editor(host) => host.game.as_ref().map(|game| game.events_snapshot()),
        }
    }

    /// Whether the picture holds a frame yet (a library draws in its tick).
    pub(super) fn has_picture(&self) -> bool {
        match self {
            Self::Library(_) => true,
            Self::Editor(host) => host.game.as_ref().is_none_or(|game| game.has_picture()),
        }
    }

    /// The game's picture, for this frame's blit or a screenshot. An
    /// in-editor game's waits for a frame being drawn.
    pub(super) fn out_texture(&self) -> Option<wgpu::Texture> {
        match self {
            // SAFETY: the texture is memory of the loaded library, which
            // stays mapped while `self` is borrowed (`stop` and drop need
            // `&mut` or ownership).
            Self::Library(host) => unsafe { host.out_texture() }.cloned(),
            Self::Editor(host) => host.game.as_ref().map(|game| game.out_texture()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::contained;

    #[test]
    fn a_panic_of_the_game_does_not_reach_the_editor() {
        assert_eq!(contained("a tick", || 1), Some(1));
        assert_eq!(contained::<()>("a tick", || panic!("game code")), None);
    }
}
