//! Hands `ui_build` to the level editor, which does not depend on it
//! (`ui_level_editor::play_build`).

use engine_state::build_config::{BuildConfigurations, TargetPlatform};
use engine_state::playback::PlaybackState;
use gpui::{AnyElement, App, AppContext as _, Entity, IntoElement as _, Window};
use pulsar_platforms::{Devices, Publishers, Requirement};
use ui_build::{BuildPicker, DevicePicker, PublisherPicker};
use ui_level_editor::play_build::{BuildButtons, PlayBuild};

struct EditorBuild;

struct Buttons {
    build: Entity<BuildPicker>,
    device: Entity<DevicePicker>,
    publisher: Entity<PublisherPicker>,
}

impl PlayBuild for EditorBuild {
    fn toolbar_buttons(&self, window: &mut Window, cx: &mut App) -> Box<dyn BuildButtons> {
        ui_build::init();
        Box::new(Buttons {
            build: cx.new(|cx| BuildPicker::new(window, cx)),
            device: cx.new(|cx| DevicePicker::new(window, cx)),
            publisher: cx.new(|cx| PublisherPicker::new(window, cx)),
        })
    }

    fn run_for_play(&self, game_args: Vec<String>, window: &mut Window, cx: &mut App) {
        ui_build::run_for_play(game_args, window, cx);
    }

    fn cancel_play_build(&self) {
        ui_build::cancel_play_build();
    }

    fn play_build_running(&self) -> bool {
        ui_build::play_build_running()
    }

    fn stop_game(&self) {
        ui_build::stop_game();
    }

    fn show_missing_tools(
        &self,
        platform: TargetPlatform,
        missing: Vec<Requirement>,
        name: String,
        window: &mut Window,
        cx: &mut App,
    ) {
        ui_build::show_missing_tools(platform, missing, name, window, cx);
    }
}

impl BuildButtons for Buttons {
    fn play(&self, state: &PlaybackState, configs: &BuildConfigurations) -> AnyElement {
        ui_build::play_button(state, configs, &self.build).into_any_element()
    }

    fn device(
        &self,
        devices: &Devices,
        configs: &BuildConfigurations,
        state: &PlaybackState,
    ) -> AnyElement {
        ui_build::device_button(devices, configs, state, &self.device).into_any_element()
    }

    fn publish(
        &self,
        publishers: &Publishers,
        configs: &BuildConfigurations,
        state: &PlaybackState,
    ) -> AnyElement {
        ui_build::publish_button(publishers, configs, state, &self.publisher).into_any_element()
    }
}

/// Call before the first window makes its toolbar.
pub(crate) fn install() {
    ui_level_editor::play_build::set_play_build(Box::new(EditorBuild));
}
