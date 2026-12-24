//! Where a player in a headset looks from.
//!
//! In a headset the game's camera is only where the player is seated: the
//! player looks around, leans and walks from there, and no tick writes that to
//! the world. The headset's host publishes the head as it drew it, and the tick
//! gives its component systems that instead of the camera
//! ([`ViewPose`]), so sounds stay where they are when the player turns their
//! head. Empty for a game on a screen.
//!
//! The handle is owned by the [`TickLoop`](crate::tick::TickLoop)
//! (`head_view()`), written by the headset's host each frame and read by the
//! tick on its thread: the pose is at most a headset frame old.

use std::sync::{Arc, Mutex};

use pulsar_component_lifecycle::ViewPose;

/// The local player's head in the world, while a headset shows the game.
/// Clones share it.
#[derive(Clone, Debug, Default)]
pub struct HeadView(Arc<Mutex<Option<ViewPose>>>);

impl HeadView {
    pub fn new() -> Self {
        Self::default()
    }

    /// The head the last headset frame was drawn from.
    pub fn get(&self) -> Option<ViewPose> {
        *self.lock()
    }

    pub fn set(&self, head: ViewPose) {
        *self.lock() = Some(head);
    }

    /// Nobody looks through a headset, or what they saw is gone (a new level).
    pub fn clear(&self) {
        *self.lock() = None;
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<ViewPose>> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::lock::SceneLockExt as _;
    use engine_backend::scene::{ObjectType, SceneWorldExt as _, Transform, TransformValue};

    use super::*;
    use crate::prelude::{TickLoop, TickMode};

    #[test]
    fn component_systems_see_from_the_head_while_there_is_one() {
        let mut game = TickLoop::new(TickMode::default(), 0);
        let seat = [3.0, 4.0, 5.0];
        {
            let mut store = game.scene_store.write_traced();
            let camera = store
                .world
                .spawn_object(engine_backend::scene::SpawnObject::new("View").with_id("view"))
                .unwrap();
            store.world.insert(camera, ObjectType::Camera);
            store.world.insert(
                camera,
                Transform::new(TransformValue {
                    position: seat,
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                }),
            );
        }
        let seen = |game: &TickLoop| game.session().scope().resource::<ViewPose>().copied();

        game.tick_once();
        let camera = seen(&game).expect("the camera is the view");
        assert_eq!(camera.position, seat);

        // The player looks over their shoulder and leans; the camera stays.
        let head = ViewPose {
            position: [3.2, 4.0, 5.0],
            forward: camera.forward.map(|axis| -axis),
            up: camera.up,
        };
        let host = game.head_view();
        host.set(head);
        game.tick_once();
        assert_eq!(seen(&game), Some(head));

        host.clear();
        game.tick_once();
        assert_eq!(seen(&game), Some(camera));
    }
}
