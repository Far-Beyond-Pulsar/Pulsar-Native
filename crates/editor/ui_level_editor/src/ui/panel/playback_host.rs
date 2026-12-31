//! The level editor as a playback host.
//!
//! The global toolbar shows the `PlaybackState` resource and publishes
//! `PlaybackCommand`s on the host bus. This editor subscribes while it exists,
//! runs the commands on the UI thread, and reports its Play-In-Editor status
//! back into the resource. Bus delivery happens on the publisher's thread, so
//! the subscription only queues; an async task drains the queue in the window.
//!
//! With several level editors open, one is the playback host: the
//! editor the user last pressed Play in, or else the first one to report. Only
//! the host reports its status and handles Stop, Pause and Step; Play goes to
//! one editor, the one last drawn in the active window ([`FrontEditor`]: a
//! hidden tab is not drawn), which becomes the host.

use engine_state::playback::{
    claim_playback_host, claim_playback_host_if_free, is_playback_host, playback,
    release_playback_host, update_playback_if_changed, PlayPhase,
};
use pulsar_events::{subscribe_playback_commands, PlaybackCommand, PlaybackSubscription};
use std::sync::atomic::{AtomicU64, Ordering};

use super::window_game;
use super::*;

/// Which open level editor the user is looking at, by host id (0: none).
/// Every open editor hears a Play, and none has reported a session yet when
/// they decide, so exactly one must be able to take it.
struct FrontEditor(AtomicU64);

static FRONT: FrontEditor = FrontEditor(AtomicU64::new(0));

impl FrontEditor {
    fn show(&self, host_id: u64) {
        self.0.store(host_id, Ordering::Relaxed);
    }

    /// Whether `host_id` is the front editor, becoming it if there is none.
    fn is_or_takes(&self, host_id: u64) -> bool {
        match self
            .0
            .compare_exchange(0, host_id, Ordering::Relaxed, Ordering::Relaxed)
        {
            Ok(_) => true,
            Err(front) => front == host_id,
        }
    }

    fn close(&self, host_id: u64) {
        let _ = self
            .0
            .compare_exchange(host_id, 0, Ordering::Relaxed, Ordering::Relaxed);
    }
}

/// Whether the editor `host_id` runs a Play: it is the front one, and no other
/// editor's session is running.
fn takes_play(front: &FrontEditor, host_id: u64, is_host: bool, stopped: bool) -> bool {
    (is_host || stopped) && front.is_or_takes(host_id)
}

/// Keeps the editor subscribed to playback commands and, when it goes away
/// as the playback host, leaves the shared state as "stopped" since it no
/// longer hosts a session.
pub(super) struct PlaybackHostBinding {
    host_id: u64,
    _subscription: PlaybackSubscription,
    _commands: Task<()>,
}

impl PlaybackHostBinding {
    /// The editor was drawn in the active window: Play is for it now.
    pub(super) fn shown(&self) {
        FRONT.show(self.host_id);
    }
}

impl Drop for PlaybackHostBinding {
    fn drop(&mut self) {
        FRONT.close(self.host_id);
        // Another editor's status is not this one's to reset; the next editor
        // to report becomes the host.
        if release_playback_host(self.host_id) {
            update_playback_if_changed(|s| {
                s.phase = PlayPhase::Stopped;
                s.paused = false;
                s.supports_control = false;
            });
        }
    }
}

impl LevelEditorPanel {
    /// `host_id` comes from `new_playback_host_id`, and is the one this
    /// editor's poll loop passes to [`publish_playback_status`].
    pub(super) fn bind_playback_host(
        host_id: u64,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> PlaybackHostBinding {
        let (tx, rx) = smol::channel::unbounded();
        let subscription = subscribe_playback_commands(move |command| {
            let _ = tx.try_send(command);
        });
        let commands = cx.spawn_in(window, async move |this, cx| {
            while let Ok(command) = rx.recv().await {
                let handled = this.update_in(cx, |panel, window, cx| {
                    // Every open level editor hears the command. Play goes to
                    // the one the user is looking at, unless another editor's
                    // session is still running; the rest go to the host.
                    let acts = match command {
                        // Not asked whether this editor's window is the active
                        // one: the Play button can be in another window (a
                        // popped out editor), or none is active (offscreen
                        // windows). The front editor picks one.
                        PlaybackCommand::Play => takes_play(
                            &FRONT,
                            host_id,
                            is_playback_host(host_id),
                            playback().get().is_stopped(),
                        ),
                        _ => is_playback_host(host_id),
                    };
                    if acts {
                        if command == PlaybackCommand::Play {
                            claim_playback_host(host_id);
                        }
                        panel.run_playback_command(command, window, cx);
                    }
                });
                if handled.is_err() {
                    break;
                }
            }
        });
        PlaybackHostBinding {
            host_id,
            _subscription: subscription,
            _commands: commands,
        }
    }

    fn run_playback_command(
        &mut self,
        command: PlaybackCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            PlaybackCommand::Play => self.on_play_scene(&PlayScene, window, cx),
            PlaybackCommand::Stop => self.on_stop_scene(&StopScene, window, cx),
            PlaybackCommand::TogglePause => {
                let mut st = self.shared_state.write();
                if let (false, Some(game)) = (st.play.pie.active, window_game::status()) {
                    window_game::set_paused(!game.paused.unwrap_or(false));
                } else if st.play.pie.active && st.play.pie.supports_control {
                    let paused = st.play.pie.paused;
                    st.play.pie.pause_request = Some(!paused);
                    st.play.pie.paused = !paused;
                }
            }
            PlaybackCommand::Step => {
                let mut st = self.shared_state.write();
                if let (false, Some(game)) = (st.play.pie.active, window_game::status()) {
                    if game.paused == Some(true) {
                        window_game::step();
                    }
                } else if st.play.pie.active && st.play.pie.paused {
                    st.play.pie.step_request = st.play.pie.step_request.saturating_add(1);
                }
            }
        }
    }
}

/// Publish the editor's play status to the shared resource, if it is the
/// playback host (or nobody is). Called from the panel's existing poll loop;
/// only a real change wakes watchers.
pub(super) fn publish_playback_status(host_id: u64, state: &LevelEditorState) {
    if !claim_playback_host_if_free(host_id) {
        return;
    }
    let pie = &state.play.pie;
    let building = pie.building || pie.pending_start.is_some() || !state.scene.is_edit_mode();
    // Play's game in a window of its own, while none runs in the editor.
    let own_window = (!pie.active && !building)
        .then(window_game::status)
        .flatten();
    let (phase, paused, supports_control) = match own_window {
        // Without control until the game said how it is doing.
        Some(game) => (
            PlayPhase::Playing,
            game.paused.unwrap_or(false),
            game.paused.is_some(),
        ),
        None => {
            let phase = if pie.active {
                PlayPhase::Playing
            } else if building {
                PlayPhase::Building
            } else {
                PlayPhase::Stopped
            };
            (phase, pie.paused, pie.supports_control)
        }
    };
    update_playback_if_changed(|s| {
        s.phase = phase;
        s.paused = paused;
        s.supports_control = supports_control;
    });
}

#[cfg(test)]
mod tests {
    use super::{takes_play, FrontEditor};
    use std::sync::atomic::AtomicU64;

    #[test]
    fn play_goes_to_the_front_editor_whatever_window_is_active() {
        let front = FrontEditor(AtomicU64::new(0));
        // Nothing was ever drawn in an active window: one editor takes it.
        assert!(takes_play(&front, 1, false, true));
        assert!(!takes_play(&front, 2, false, true));

        front.show(2);
        assert!(takes_play(&front, 2, false, true));
        assert!(!takes_play(&front, 1, false, true));
        // Another editor's session is running.
        assert!(!takes_play(&front, 2, false, false));
        // Its own: Play reloads.
        assert!(takes_play(&front, 2, true, false));

        front.close(2);
        assert!(takes_play(&front, 1, false, true));
    }
}
