//! Where the player looks from, when only the host knows it.
//!
//! A tick gives its component systems the point of view of the player
//! ([`ViewPose`]): the camera of the world that the frame is drawn from. Two
//! views are no camera of the world, so the host that draws them publishes them:
//!
//! - **The head of a player in a headset** (`TickLoop::head_view`). The game's
//!   camera is only where the player is seated: the player looks around, leans
//!   and walks from there, and no tick writes that to the world. It goes before
//!   the world's camera, so sounds stay where they are when the player turns
//!   their head.
//! - **The free camera** (`TickLoop::free_view`), or a camera that game code
//!   pushed to the window. It counts where the world has no camera, and while
//!   the player flies. Without it a level that has no camera would have no
//!   storms, no lightning and no thunder, because all of them are made round
//!   whoever sees them.
//!
//! The handles are owned by the [`TickLoop`](crate::tick::TickLoop), written by
//! the host and read by the tick on its thread: a pose is at most a frame old.

use std::sync::{Arc, Mutex};

use pulsar_component_lifecycle::ViewPose;

/// A view of the local player's that the host draws. Clones share it.
#[derive(Clone, Debug, Default)]
pub struct HostView(Arc<Mutex<Option<ViewPose>>>);

impl HostView {
    pub fn new() -> Self {
        Self::default()
    }

    /// What the host published last.
    pub fn get(&self) -> Option<ViewPose> {
        *self.lock()
    }

    pub fn set(&self, view: ViewPose) {
        *self.lock() = Some(view);
    }

    /// Nobody looks from there, or what they saw is gone (a new level).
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

    #[test]
    fn component_systems_see_from_the_free_camera_where_the_world_has_none() {
        let mut game = TickLoop::new(TickMode::default(), 0);
        let seen = |game: &TickLoop| game.session().scope().resource::<ViewPose>().copied();
        game.tick_once();
        assert_eq!(seen(&game), None, "nobody looks");

        let flies = |x: f64| ViewPose {
            position: [x, 2.0, 3.0],
            forward: [0.0, 0.0, -1.0],
            up: [0.0, 1.0, 0.0],
        };
        let host = game.free_view();
        host.set(flies(1.0));
        game.tick_once();
        assert_eq!(seen(&game), Some(flies(1.0)));

        // The world's camera is what is drawn, until the player flies off.
        {
            let mut store = game.scene_store.write_traced();
            let camera = store
                .world
                .spawn_object(engine_backend::scene::SpawnObject::new("View").with_id("view"))
                .unwrap();
            store.world.insert(camera, ObjectType::Camera);
        }
        game.tick_once();
        assert_eq!(seen(&game).expect("a camera").position, [0.0; 3]);
        game.control().set_ejected(true);
        host.set(flies(5.0));
        game.tick_once();
        assert_eq!(seen(&game), Some(flies(5.0)));
        game.control().set_ejected(false);
        game.tick_once();
        assert_eq!(seen(&game).expect("a camera").position, [0.0; 3]);
    }
}
