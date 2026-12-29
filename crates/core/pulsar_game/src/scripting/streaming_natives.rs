//! The `streaming::` natives: a script asks for a place to be loaded, and hears
//! when it is (`engine_backend::scene::level_streaming::sources`).

use engine_backend::scene::level_streaming::layers::{self, LayerState};
use engine_backend::scene::level_streaming::sources::{self, AreaState, SourceId, StreamingSource};
use glam::Vec3;
use pulsar_script_vm::{Host, NativeFn, NativeRegistration, Obj};

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

fn at(position: Vec3) -> StreamingSource {
    StreamingSource::at(position.as_dvec3().to_array())
}

fn state(host: &mut Host<'_>, source: i64) -> AreaState {
    sources::area_state(host.world(), SourceId::from_bits(source))
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::add_source")
                .doc(
                    "Ask for what is around `position` to be loaded, as it is around the \
                     player, and keep it loaded until `Remove Streaming Source` or the end of \
                     the level. To teleport: add a source there, wait until `Is Area Ready`, \
                     move the player and remove the source. Works in a level that does not \
                     stream too: there it is ready at once.",
                )
                .attr("category", "Level Streaming")
                .attr("display_name", "Add Streaming Source")
                .attr("outputs", "source")
                .params(["position"])
                .build(|host: &mut Host<'_>, position: Obj<Vec3>| {
                    sources::add(host.world(), at(position.0)).to_bits()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::move_source")
                .doc("Move a streaming source. False when there is no such source.")
                .attr("category", "Level Streaming")
                .attr("display_name", "Move Streaming Source")
                .attr("outputs", "moved")
                .params(["source", "position"])
                .build(|host: &mut Host<'_>, source: i64, position: Obj<Vec3>| {
                    let id = SourceId::from_bits(source);
                    let world = host.world();
                    sources::get(world, id).is_some_and(|now| {
                        let position = at(position.0).position;
                        sources::set(world, id, StreamingSource { position, ..now })
                    })
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::remove_source")
                .doc(
                    "Nothing has to stay loaded for this source any more. False when there is \
                     no such source.",
                )
                .attr("category", "Level Streaming")
                .attr("display_name", "Remove Streaming Source")
                .attr("outputs", "removed")
                .params(["source"])
                .build(|host: &mut Host<'_>, source: i64| {
                    sources::remove(host.world(), SourceId::from_bits(source))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::is_ready")
                .doc(
                    "Whether every object around a streaming source is in the world. It is \
                     false in the tick the source was added. Check `Has Area Failed` too: a \
                     part that cannot be read never gets ready.",
                )
                .side_effect_free()
                .attr("category", "Level Streaming")
                .attr("display_name", "Is Area Ready")
                .attr("outputs", "ready")
                .params(["source"])
                .build(|host: &mut Host<'_>, source: i64| {
                    state(host, source) == AreaState::Ready
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::has_failed")
                .doc(
                    "Whether everything around a streaming source is in the world but for parts \
                     that could not be read (the log says which).",
                )
                .side_effect_free()
                .attr("category", "Level Streaming")
                .attr("display_name", "Has Area Failed")
                .attr("outputs", "failed")
                .params(["source"])
                .build(|host: &mut Host<'_>, source: i64| {
                    matches!(state(host, source), AreaState::Failed { .. })
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::set_layer")
                .doc("Turn a layer of the level on or off: the objects that name it in the editor. What play changed in it is kept while it is off, and in saved games. False when the level has no such layer.")
                .attr("category", "Level Streaming")
                .attr("display_name", "Set Layer")
                .attr("outputs", "found")
                .params(["layer", "on"])
                .build(|host: &mut Host<'_>, layer: String, on: bool| {
                    layers::set_on(host.world(), &layer, on)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::prepare_layer")
                .doc("Load a layer of the level without its objects being in the world, so that Set Layer turns it on sooner. What is near is loaded, as for a layer that is on; `Is Layer Ready` says when that is done. A layer that is on goes out of the world and stays loaded; Set Layer with false unloads it. What play changed in it is kept. False when the level has no such layer.")
                .attr("category", "Level Streaming")
                .attr("display_name", "Prepare Layer")
                .attr("outputs", "found")
                .params(["layer"])
                .build(|host: &mut Host<'_>, layer: String| {
                    layers::set(host.world(), &layer, LayerState::Ready)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::unload_layer")
                .doc("Turn a layer of the level off and forget what play changed in it: when Set Layer turns it on again, also right after this, its objects are as the level has them, and those that were destroyed are back. That includes objects that play moved and those that a player carries: they are taken away. For something that a player is to keep, give them an object made in play in its place, as that is of no layer. Set Layer with false keeps the changes instead, and leaves a player what they carry. An object with something under it that the level does not have there stays as it is, and so does one that does not stream, such as one with a script or one that is Always Loaded: Unload Layer does not reset it. False when the level has no such layer.")
                .attr("category", "Level Streaming")
                .attr("display_name", "Unload Layer")
                .attr("outputs", "found")
                .params(["layer"])
                .build(|host: &mut Host<'_>, layer: String| {
                    layers::unload(host.world(), &layer)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::is_layer_on")
                .doc("Whether a layer is on, or was just turned on. False for one that is only prepared. While `Is Layer Waiting`, it says how the layer was before.")
                .side_effect_free()
                .attr("category", "Level Streaming")
                .attr("display_name", "Is Layer On")
                .attr("outputs", "on")
                .params(["layer"])
                .build(|host: &mut Host<'_>, layer: String| {
                    layers::is_on(host.world(), &layer)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::is_layer_ready")
                .doc("Whether what was last asked of a layer is done: it is on and what of it is near is in the world, it is prepared and that is loaded, or it is off and gone. It waits for everything else that is streaming in, and is also true when a part of the layer could not be read (the log says which). In a world of several servers, on all of them that are running. The first server has to say so: on one that starts while the first is away it is false for every layer until the first is back.")
                .side_effect_free()
                .attr("category", "Level Streaming")
                .attr("display_name", "Is Layer Ready")
                .attr("outputs", "ready")
                .params(["layer"])
                .build(|host: &mut Host<'_>, layer: String| {
                    layers::is_ready(host.world(), &layer)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("streaming::is_layer_waiting")
                .doc("Whether something asked of a layer has yet to be decided. In a world of several servers the first one decides about layers. Until it answers, and that is until it is back when it is away, the layer stays as it was on every server; only the last thing that was asked is done then. Always false in a world with one server.")
                .side_effect_free()
                .attr("category", "Level Streaming")
                .attr("display_name", "Is Layer Waiting")
                .attr("outputs", "waiting")
                .params(["layer"])
                .build(|host: &mut Host<'_>, layer: String| {
                    layers::is_waiting(host.world(), &layer)
                })
        },
    }
}
