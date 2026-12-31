//! The `game::` natives about the picture the player sees: where a point of the
//! world is on the screen (`pulsar_scene_model::drawn_view`), and that the
//! camera jumped (`pulsar_scene_model::camera_cuts`).

use glam::{Vec2, Vec3};
use pulsar_scene_model::{camera_cuts, drawn_view};
use pulsar_script_vm::{Host, NativeFn, NativeRegistration, Obj};

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::world_to_screen")
                .doc(
                    "Where a point of the world is in the player's picture, by the camera the \
                     last frame was drawn with (its lens included). `position` goes from 0 at \
                     the left and top to 1 at the right and bottom, `pixels` is the same in \
                     pixels. `in_front` is false for a point behind the camera; `on_screen` \
                     is whether the point is inside the picture (something may still hide it). \
                     Off screen, `position` goes past 0 and 1 on the side the point is on, \
                     behind the camera too. Before the first frame, on a server and in a \
                     headset both are false. To keep a widget on an object, turn on its \
                     component's `Follow Object` instead: it moves with the frame itself.",
                )
                .side_effect_free()
                .attr("category", "Game")
                .attr("display_name", "World To Screen")
                .attr("outputs", "position,pixels,on_screen,in_front")
                .params(["point"])
                .build(|host: &mut Host<'_>, point: Obj<Vec3>| {
                    let Some(view) = drawn_view::last_drawn(host.world()) else {
                        return (Obj(Vec2::ZERO), Obj(Vec2::ZERO), false, false);
                    };
                    let seen = view.project(point.0.as_dvec3());
                    (
                        Obj(seen.position),
                        Obj(view.pixels(&seen)),
                        seen.on_screen(),
                        seen.in_front,
                    )
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("game::camera_cut")
                .doc(
                    "Say that the camera jumped, so that the next frame starts without the \
                     history of the frames before it and nothing smears across the jump. Use it \
                     with a teleport of the object the player looks through. A change of view \
                     target is a cut by itself, and a blend is none.",
                )
                .attr("category", "Game")
                .attr("display_name", "Camera Cut")
                .build(|host: &mut Host<'_>| {
                    let Ok(world) = host.world_mut() else {
                        tracing::warn!("game::camera_cut needs write access; nothing happens");
                        return;
                    };
                    camera_cuts::cut(world);
                })
        },
    }
}
