//! The `graphics::` natives every script has: what a game's options menu
//! shows and chooses (the window, vsync, HDR, frame rate caps and the renderer's
//! settings), and keeping those choices.
//!
//! Choices go straight to the host's shared [`GameControl`], so a script
//! reads back what it just set. The window follows on its next turn. Saving
//! is a request to the host, so that it keeps what was asked before it (the
//! frame rate cap, `game::set_frame_rate_cap`, is such a request). See
//! [`crate::player_graphics`] for what is kept and where nothing applies.

use std::sync::Mutex;

use engine_state::settings::ConfigValue;
use pulsar_scenedb::World;
use pulsar_script_vm::{Host, NativeFn, NativeRegistration};

use super::game_natives::request;
use crate::game_control::{GameControl, HostRequest, WindowMode, WindowRequest};
use crate::player_graphics::{self, SettingValue};

/// Called by [`new_runtime`](super::new_runtime) so the linker keeps this
/// module's registrations in every host that builds the engine's runtime.
pub(super) fn keep_linked() {}

/// The host's [`GameControl`], as a `World` extension.
#[derive(Default)]
struct Attached(Mutex<Option<GameControl>>);

/// Let the natives of `world` reach `control`.
pub(crate) fn attach(world: &World, control: &GameControl) {
    // Replaced, not kept: a later Play runs on the same world.
    *world
        .extension::<Attached>()
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(control.clone());
}

/// The control of the host that runs `host`'s script; a detached one, which
/// nothing follows, outside a game (a construction preview).
pub(super) fn control(host: &mut Host<'_>) -> GameControl {
    let attached = host.world().extension::<Attached>();
    let control = attached
        .0
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    control.unwrap_or_default()
}

/// `1920x1080`.
fn size_text(size: [u32; 2]) -> String {
    format!("{}x{}", size[0], size[1])
}

fn parse_size(text: &str) -> Option<[u32; 2]> {
    let (width, height) = text.trim().split_once(['x', 'X', '×'])?;
    let side = |text: &str| text.trim().parse::<u32>().ok().filter(|side| *side > 0);
    Some([side(width)?, side(height)?])
}

/// The display `name` names, or the one the window is on.
fn display_named(control: &GameControl, name: &str) -> Option<crate::game_control::Display> {
    let displays = control.displays();
    let current = control.window_display();
    let wanted = if name.trim().is_empty() {
        current.as_str()
    } else {
        name
    };
    displays
        .iter()
        .find(|display| display.name == wanted)
        .cloned()
}

fn set_window(control: &GameControl, mode: &str, resolution: &str, display: &str) {
    let Some(mode) = WindowMode::parse(mode) else {
        tracing::warn!(
            mode,
            "graphics::set_window: the mode is `Windowed`, `Borderless` or `Exclusive`"
        );
        return;
    };
    let size = if resolution.trim().is_empty() {
        // The display's size, else what the window has now.
        display_named(control, display)
            .map(|display| display.size)
            .or_else(|| control.window_state().map(|state| state.size))
    } else {
        parse_size(resolution)
    };
    let Some(size) = size else {
        tracing::warn!(
            resolution,
            "graphics::set_window: a resolution is written like `1920x1080`"
        );
        return;
    };
    control.set_window(WindowRequest {
        mode,
        display: display.to_owned(),
        size,
    });
}

fn set_setting(control: &GameControl, native: &str, setting: &str, value: SettingValue) {
    if let Err(error) = control.set_graphics_setting(setting, value) {
        tracing::warn!("{native}: {error}");
    }
}

fn frame_rate(fps: i64) -> u32 {
    u32::try_from(fps.max(0)).unwrap_or(u32::MAX)
}

/// A frame rate cap in effect: the game's, or the project's.
fn frame_rate_cap(control: &GameControl) -> i64 {
    match control.frame_rate_cap() {
        Some(fps) => i64::from(fps),
        None => engine_state::settings::global_config()
            .get("project", "graphics", "frame_rate_cap")
            .ok()
            .and_then(|value| match value {
                ConfigValue::Int(fps) => Some(fps),
                ConfigValue::Float(fps) => Some(fps as i64),
                _ => None,
            })
            .unwrap_or(0),
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_window")
                .doc(
                    "How the game's window stands: `Windowed`, `Borderless` (over the whole \
                     display) or `Exclusive` (a video mode of its own). `resolution` is like \
                     `1920x1080`, empty for the display's size; `display` a name from Get \
                     Displays, empty for the one the window is on. Standalone games only.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set Window")
                .attr("pin_type.mode", "WindowModeName")
                .params(["mode", "resolution", "display"])
                .build(|host: &mut Host<'_>, mode: String, resolution: String, display: String| {
                    set_window(&control(host), &mode, &resolution, &display);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::window_mode")
                .doc("`Windowed`, `Borderless` or `Exclusive`; empty without a window.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Window Mode")
                .build(|host: &mut Host<'_>| -> String {
                    let control = control(host);
                    control
                        .chosen_window()
                        .map(|request| request.mode)
                        .or_else(|| control.window_state().map(|state| state.mode))
                        .map_or_else(String::new, |mode| mode.name().to_owned())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::window_resolution")
                .doc("The window's picture, like `1920x1080`; empty without a window.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Window Resolution")
                .build(|host: &mut Host<'_>| -> String {
                    control(host)
                        .window_state()
                        .map_or_else(String::new, |state| size_text(state.size))
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::displays")
                .doc("The names of this machine's displays; empty without a window.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Displays")
                .build(|host: &mut Host<'_>| -> Vec<String> {
                    control(host)
                        .displays()
                        .into_iter()
                        .map(|display| display.name)
                        .collect()
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::display")
                .doc("The name of the display the window is on; empty without a window.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Window Display")
                .build(|host: &mut Host<'_>| -> String { control(host).window_display() })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::resolutions")
                .doc(
                    "The resolutions of a display (empty: the one the window is on), like \
                     `1920x1080`, the smallest first: the choices for Set Window.",
                )
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Resolutions")
                .params(["display"])
                .build(|host: &mut Host<'_>, display: String| -> Vec<String> {
                    display_named(&control(host), &display).map_or_else(Vec::new, |display| {
                        display.sizes.into_iter().map(size_text).collect()
                    })
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::has_focus")
                .doc("Whether the game's window has the player's input.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Has Window Focus")
                .build(|host: &mut Host<'_>| -> bool { control(host).has_focus() })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_vsync")
                .doc(
                    "On: frames are shown with the display's refresh. Off: as soon as they are \
                     done, with the least delay. Standalone games only.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set VSync")
                .params(["on"])
                .build(|host: &mut Host<'_>, on: bool| control(host).set_vsync(on))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::vsync")
                .doc("Whether vsync is on.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get VSync")
                .build(|host: &mut Host<'_>| -> bool {
                    let control = control(host);
                    control
                        .vsync()
                        .or_else(|| control.window_state().map(|state| state.vsync))
                        .unwrap_or(true)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_hdr")
                .doc(
                    "Send an HDR display HDR: highlights go on above white, up to the brightest \
                     the display shows. Nothing changes on a display without it (Is HDR \
                     Available). Standalone games only.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set HDR")
                .params(["on"])
                .build(|host: &mut Host<'_>, on: bool| control(host).set_hdr(on))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::hdr")
                .doc("Whether HDR is chosen, or while nothing is, whether the display is sent it.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get HDR")
                .build(|host: &mut Host<'_>| -> bool {
                    let control = control(host);
                    control
                        .hdr()
                        .or_else(|| control.window_state().map(|state| state.hdr))
                        .unwrap_or(false)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::hdr_available")
                .doc(
                    "Whether the window is on a display that has HDR on, in the system's settings \
                     too: whether an options menu offers Set HDR.",
                )
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Is HDR Available")
                .build(|host: &mut Host<'_>| -> bool {
                    control(host)
                        .window_state()
                        .is_some_and(|state| state.hdr_available)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::frame_rate_cap")
                .doc("The most frames a second the game draws (Set Frame Rate Cap); 0 for no cap.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Frame Rate Cap")
                .build(|host: &mut Host<'_>| -> i64 { frame_rate_cap(&control(host)) })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_unfocused_frame_rate_cap")
                .doc(
                    "Draw at most this many frames a second while the window has no focus, to \
                     save power; 0 for no cap of its own.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set Unfocused Frame Rate Cap")
                .params(["fps"])
                .build(|host: &mut Host<'_>, fps: i64| {
                    control(host).set_unfocused_frame_rate_cap(frame_rate(fps));
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::unfocused_frame_rate_cap")
                .doc("The cap while the window has no focus; 0 for none.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Unfocused Frame Rate Cap")
                .build(|host: &mut Host<'_>| -> i64 {
                    i64::from(control(host).unfocused_frame_rate_cap())
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::settings")
                .doc(
                    "The name of every quality setting a game can choose, as `group.key` \
                     (`rendering.tsr_quality`), those of enabled plugins included.",
                )
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Graphics Settings")
                .build(|| -> Vec<String> { pulsar_settings::project::rendering::player_setting_names() })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::choices")
                .doc("The values a choice setting offers; empty for a toggle or a number.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Setting Choices")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting"])
                .build(|setting: String| -> Vec<String> {
                    player_graphics::setting_choices(&setting)
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_toggle")
                .doc(
                    "Turn a quality setting on or off. Some rebuild the renderer, which takes a \
                     moment; the old picture stays until then.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set Graphics Toggle")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting", "on"])
                .build(|host: &mut Host<'_>, setting: String, on: bool| {
                    let value = SettingValue::Toggle(on);
                    set_setting(&control(host), "graphics::set_toggle", &setting, value);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_number")
                .doc(
                    "Set a quality setting that is a number. One outside the setting's range is \
                     taken to the nearest end.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set Graphics Number")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting", "value"])
                .build(|host: &mut Host<'_>, setting: String, value: f64| {
                    let value = SettingValue::Number(value);
                    set_setting(&control(host), "graphics::set_number", &setting, value);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::set_choice")
                .doc(
                    "Set a quality setting that is a choice, to one of Get Setting Choices \
                     (`rendering.tsr_quality` to `performance`).",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Set Graphics Choice")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting", "value"])
                .build(|host: &mut Host<'_>, setting: String, value: String| {
                    let value = SettingValue::Choice(value);
                    set_setting(&control(host), "graphics::set_choice", &setting, value);
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::get_toggle")
                .doc("Whether a toggle setting is on; false for anything else.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Graphics Toggle")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting"])
                .build(|host: &mut Host<'_>, setting: String| -> bool {
                    matches!(
                        control(host).graphics_setting(&setting),
                        Some(SettingValue::Toggle(true))
                    )
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::get_number")
                .doc("The value of a number setting; 0 for anything else.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Graphics Number")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting"])
                .build(|host: &mut Host<'_>, setting: String| -> f64 {
                    match control(host).graphics_setting(&setting) {
                        Some(SettingValue::Number(n)) => n,
                        _ => 0.0,
                    }
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::get_choice")
                .doc("The value of a choice setting; empty for anything else.")
                .side_effect_free()
                .attr("category", "Graphics")
                .attr("display_name", "Get Graphics Choice")
                .attr("pin_type.setting", "GraphicsSettingName")
                .params(["setting"])
                .build(|host: &mut Host<'_>, setting: String| -> String {
                    match control(host).graphics_setting(&setting) {
                        Some(SettingValue::Choice(text)) => text,
                        _ => String::new(),
                    }
                })
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::save")
                .doc(
                    "Keep the player's graphics choices (window, vsync, HDR, frame rate caps and \
                     quality settings) for the next time the game starts. Standalone games only.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Save Graphics Options")
                .build(|| request("graphics::save", HostRequest::SaveGraphicsOptions))
        },
    }
}

inventory::submit! {
    NativeRegistration {
        build: || {
            NativeFn::builder("graphics::reset")
                .doc(
                    "Put the quality settings back to the project's and forget the saved \
                     choices. The window, vsync and HDR are the project's again from the next start.",
                )
                .attr("category", "Graphics")
                .attr("display_name", "Reset Graphics Options")
                .build(|host: &mut Host<'_>| {
                    if let Err(error) = control(host).reset_graphics() {
                        tracing::warn!("graphics::reset: {error}");
                    }
                })
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolutions_are_written_and_read_as_width_by_height() {
        assert_eq!(size_text([1920, 1080]), "1920x1080");
        assert_eq!(parse_size(" 1280 X 720 "), Some([1280, 720]));
        assert_eq!(parse_size("0x720"), None);
        assert_eq!(parse_size("big"), None);
    }

    #[test]
    fn a_window_needs_a_mode_and_a_size() {
        let control = GameControl::default();
        set_window(&control, "Fullscreen", "1280x720", "");
        set_window(&control, "Windowed", "wide", "");
        // No display to take the size from.
        set_window(&control, "Borderless", "", "");
        assert_eq!(control.chosen_window(), None);
        set_window(&control, "windowed", "1280x720", "");
        assert_eq!(
            control.chosen_window(),
            Some(WindowRequest {
                mode: WindowMode::Windowed,
                display: String::new(),
                size: [1280, 720],
            })
        );
    }
}
