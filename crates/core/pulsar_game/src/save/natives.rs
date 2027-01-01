//! The `save::` natives every script has: saving, loading and deleting a
//! slot, and what a load menu shows.
//!
//! Saving, loading and deleting are requests to the host, like
//! `game::load_level`: they happen after the script phase, and `GameSaved` /
//! `GameLoaded` say how it went. The questions are answered from what the
//! tick loop keeps beside the world ([`super::session`]).

use pulsar_script_vm::{Host, NativeFn, NativeRegistration};

use super::session::with_session;
use super::store::SlotInfo;
use crate::game_control::HostRequest;
use crate::scripting::game_natives::request;

/// Called by `scripting::new_runtime` so the linker keeps this module's
/// registrations in every host that builds the engine's runtime.
pub(crate) fn keep_linked() {}

/// `of` for the slot `slot`, or its default when there is no such save.
fn slot_info<T: Default>(host: &mut Host<'_>, slot: &str, of: impl Fn(&SlotInfo) -> T) -> T {
    with_session(host.world(), |session| {
        session
            .slots()
            .iter()
            .find(|info| info.slot == slot)
            .map(of)
            .unwrap_or_default()
    })
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::save")
                .doc(
                    "Save the game to a slot (letters, digits, spaces, `-` and `_`), replacing \
                     what it held. Everything that changed since the level loaded is saved: \
                     objects moved, changed, destroyed and spawned, and every script's \
                     variables. A Save Game component keeps an object out. The file is written \
                     in the background; the event `GameSaved` says when, with an error text \
                     that is empty when it worked.",
                )
                .attr("category", "Save Game")
                .attr("display_name", "Save Game")
                .params(["slot"])
                .build(|slot: String| request("save::save", HostRequest::SaveGame(slot)))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::autosave")
                .doc(
                    "Save the game to a slot by itself, again and again, with this many seconds \
                     of play between two saves. A save the game makes itself starts the time \
                     over. 0 seconds stops it. It goes on in every level until the game ends. \
                     The event `GameSaved` follows each save, as with Save Game.",
                )
                .attr("category", "Save Game")
                .attr("display_name", "Set Autosave")
                .params(["slot", "seconds"])
                .build(|slot: String, seconds: i64| {
                    let seconds = u32::try_from(seconds.max(0)).unwrap_or(u32::MAX);
                    request("save::autosave", HostRequest::Autosave { slot, seconds })
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::report")
                .doc(
                    "What the save in a slot consists of, as text to read while you make the \
                     game: its size, how much each kind of object, component and place takes, \
                     and what could not be saved. It reads the whole file, so do not call it \
                     every frame.",
                )
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Describe Save")
                .params(["slot"])
                .build(|host: &mut Host<'_>, slot: String| {
                    let store = with_session(host.world(), |session| session.store.clone());
                    match store.map(|store| store.report(&slot)) {
                        Some(Ok(report)) => report.to_string(),
                        Some(Err(error)) => error.to_string(),
                        None => "there are no saved games here".to_owned(),
                    }
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::load")
                .doc(
                    "Load the game saved in a slot. The current level ends completely and the \
                     saved one loads, as with Load Level; then everything is as it was saved. \
                     Scripts run their begin_play first, and their saved variables win over \
                     what it sets. The event `GameLoaded` follows. When the save cannot be \
                     loaded, the game goes on and the event carries an error text.",
                )
                .attr("category", "Save Game")
                .attr("display_name", "Load Game")
                .params(["slot"])
                .build(|slot: String| request("save::load", HostRequest::LoadGame(slot)))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::delete")
                .doc("Delete the save in a slot. Deleting an empty slot does nothing.")
                .attr("category", "Save Game")
                .attr("display_name", "Delete Save")
                .params(["slot"])
                .build(|slot: String| request("save::delete", HostRequest::DeleteSave(slot)))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::forget_level")
                .doc(
                    "Forget how the player left a level: it starts over the next time it loads. \
                     The current level can be named too: it plays on, and is not remembered.",
                )
                .attr("category", "Save Game")
                .attr("display_name", "Forget Level")
                .attr("pin_type.level", "LevelPath")
                .params(["level"])
                .build(|level: String| {
                    request("save::forget_level", HostRequest::ForgetLevel(level))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::forget_levels")
                .doc(
                    "Forget how the player left every level, the current one too: each starts \
                     over the next time it loads. A New Game does this before its Load Level. \
                     The saves in the slots stay.",
                )
                .attr("category", "Save Game")
                .attr("display_name", "Forget All Levels")
                .build(|| request("save::forget_levels", HostRequest::ForgetLevels))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::exists")
                .doc("Whether a slot holds a save.")
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Does Save Exist")
                .params(["slot"])
                .build(|host: &mut Host<'_>, slot: String| slot_info(host, &slot, |_| true))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::slots")
                .doc("The slots that hold a save, the newest first.")
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Get Save Slots")
                .build(|host: &mut Host<'_>| -> Vec<String> {
                    with_session(host.world(), |session| {
                        session.slots().iter().map(|info| info.slot.clone()).collect()
                    })
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::level_of")
                .doc("The level a save was made in; empty when the slot holds none.")
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Get Save Level")
                .params(["slot"])
                .build(|host: &mut Host<'_>, slot: String| {
                    slot_info(host, &slot, |info| info.level.clone())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::time_of")
                .doc(
                    "When a save was made, in seconds since 1970 (UTC); 0 when the slot holds \
                     none.",
                )
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Get Save Time")
                .params(["slot"])
                .build(|host: &mut Host<'_>, slot: String| {
                    slot_info(host, &slot, |info| info.saved_at as i64)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::play_time_of")
                .doc("The seconds played when a save was made; 0 when the slot holds none.")
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Get Save Play Time")
                .params(["slot"])
                .build(|host: &mut Host<'_>, slot: String| {
                    slot_info(host, &slot, |info| info.play_seconds)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::is_newer")
                .doc(
                    "Whether a newer version of the game made the save in a slot. This version \
                     can neither load it nor save over it; Delete Save frees the slot.",
                )
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Is Save Newer")
                .params(["slot"])
                .build(|host: &mut Host<'_>, slot: String| {
                    slot_info(host, &slot, |info| info.newer)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::play_time")
                .doc("The seconds played so far, over every session since the first save.")
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Get Play Time")
                .build(|host: &mut Host<'_>| {
                    with_session(host.world(), |session| session.play_seconds)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("save::loaded_slot")
                .doc(
                    "The slot the level being played was loaded from; empty when it started \
                     fresh. A begin_play that sets a new game up can ask it.",
                )
                .side_effect_free()
                .attr("category", "Save Game")
                .attr("display_name", "Get Loaded Slot")
                .build(|host: &mut Host<'_>| {
                    with_session(host.world(), |session| {
                        session.loaded.clone().unwrap_or_default()
                    })
                })
        },
    }
}
