//! The keys and mouse buttons a player holds down in the game's own window.
//!
//! A window without the focus is not told that a key or a button went up, and
//! whether the system makes one up for it differs per platform. The game would
//! then walk or fire on until the same key is pressed again. So what is held is
//! let go when the focus leaves, as the game's panel in the editor does.

use engine_backend::scene::game_hooks::ClaimedButtons;
use pulsar_events::builtin::{
    KeyDown, KeyUp, MouseButtonDown, MouseButtonUp, PointerClaimedDown, PointerClaimedUp,
};
use pulsar_events::gamma::Channel;
use pulsar_events::EventHub;

/// Where the pointer is said to be when a claimed press ends because the focus
/// left: over nothing, so that a held on-screen button is not clicked by it.
const OVER_NOTHING: (f64, f64) = (-1.0, -1.0);

/// Publishes keys and mouse buttons as input events and remembers which are
/// down.
#[derive(Default)]
pub(super) struct HeldInput {
    keys: Vec<i64>,
    buttons: Vec<i64>,
    /// Buttons whose press the screen claimed (an on-screen button's).
    claimed: ClaimedButtons,
}

impl HeldInput {
    pub fn key_down(&mut self, events: &EventHub, key: i64) {
        if !self.keys.contains(&key) {
            self.keys.push(key);
        }
        events.publish(Channel::Global, KeyDown { key });
    }

    /// A key that is not down was let go when the focus left, or was pressed
    /// in another window: the game is not told.
    pub fn key_up(&mut self, events: &EventHub, key: i64) {
        if take(&mut self.keys, key) {
            events.publish(Channel::Global, KeyUp { key });
        }
    }

    /// `button` went down with the cursor at (`x`, `y`). `claimed`: something
    /// on screen takes the press, so gameplay does not see it.
    pub fn button_down(
        &mut self,
        events: &EventHub,
        button: i64,
        claimed: bool,
        (x, y): (f64, f64),
    ) {
        if !self.buttons.contains(&button) {
            self.buttons.push(button);
        }
        self.claimed.pressed(button, claimed);
        if claimed {
            events.publish(Channel::Global, PointerClaimedDown { button, x, y });
        } else {
            events.publish(Channel::Global, MouseButtonDown { button });
        }
    }

    /// The counterpart of [`Self::button_down`]; as with a key, only for a
    /// button that is down.
    pub fn button_up(&mut self, events: &EventHub, button: i64, (x, y): (f64, f64)) {
        if !take(&mut self.buttons, button) {
            return;
        }
        if self.claimed.released(button) {
            events.publish(Channel::Global, PointerClaimedUp { button, x, y });
        } else {
            events.publish(Channel::Global, MouseButtonUp { button });
        }
    }

    /// Let go of everything that is down: the window lost the focus.
    pub fn release_all(&mut self, events: &EventHub) {
        for key in std::mem::take(&mut self.keys) {
            events.publish(Channel::Global, KeyUp { key });
        }
        for button in self.buttons.clone() {
            self.button_up(events, button, OVER_NOTHING);
        }
    }
}

/// Remove `value` from `held`: whether it was there.
fn take(held: &mut Vec<i64>, value: i64) -> bool {
    let at = held.iter().position(|&held| held == value);
    at.map(|at| held.swap_remove(at)).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_events::gamma::{DynValue, SubscribeOptions, SyncSubscription};
    use pulsar_events::FlushPoint;
    use std::sync::{Arc, Mutex};

    type Heard = Arc<Mutex<Vec<(&'static str, i64)>>>;

    /// Records which key or button each input event names.
    fn listen(hub: &EventHub) -> (Heard, Vec<SyncSubscription>) {
        let heard = Heard::default();
        let subscriptions = [
            "KeyDown",
            "KeyUp",
            "MouseButtonDown",
            "MouseButtonUp",
            "PointerClaimedDown",
            "PointerClaimedUp",
        ]
        .map(|name| {
            let id = hub.descriptor_by_name(name).unwrap().id;
            let log = heard.clone();
            hub.bus()
                .subscribe_dyn(id, SubscribeOptions::default(), move |event| {
                    if let DynValue::I64(what) = event.fields[0] {
                        log.lock().unwrap().push((name, what));
                    }
                })
        });
        (heard, subscriptions.into())
    }

    fn drain(hub: &EventHub, heard: &Heard) -> Vec<(&'static str, i64)> {
        hub.flush(FlushPoint::AfterInput);
        std::mem::take(&mut heard.lock().unwrap())
    }

    #[test]
    fn what_is_held_is_let_go_once_when_the_focus_leaves() {
        let hub = EventHub::new();
        let (heard, _subscriptions) = listen(&hub);
        let mut held = HeldInput::default();
        held.key_down(&hub, 41);
        held.key_down(&hub, 19);
        held.key_up(&hub, 19);
        held.button_down(&hub, 1, false, (5.0, 5.0));
        held.button_down(&hub, 0, true, (5.0, 5.0));
        drain(&hub, &heard);

        held.release_all(&hub);
        assert_eq!(
            drain(&hub, &heard),
            [("KeyUp", 41), ("MouseButtonUp", 1), ("PointerClaimedUp", 0)]
        );
        // The system's own releases, late or after the focus came back.
        held.key_up(&hub, 41);
        held.button_up(&hub, 1, (5.0, 5.0));
        held.release_all(&hub);
        assert_eq!(drain(&hub, &heard), []);

        held.key_down(&hub, 41);
        held.key_up(&hub, 41);
        assert_eq!(drain(&hub, &heard), [("KeyDown", 41), ("KeyUp", 41)]);
    }
}
