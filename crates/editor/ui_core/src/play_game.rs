//! The level editor's Play in the editor's own process, run by `pulsar_game`.

use std::path::Path;
use std::sync::Arc;

use engine_backend::subsystems::render::camera_flight::CameraFlight;
use pulsar_game::embed::{InEditorGame, InEditorStart};
use pulsar_game::play_content::PlayContent as Read;
use pulsar_pie_abi::InputEvent;
use ui_level_editor::play_game::{
    set_play_game, EditorGame, EditorGameStart, PlayContent, PlayGame, ZoneBox, ZoneView,
};

pub(crate) fn install() {
    set_play_game(Box::new(Runtime));
}

struct Runtime;

impl PlayGame for Runtime {
    fn read_content(&self, project_root: &Path, level: &Path) -> PlayContent {
        Some(Arc::new(Read::read(project_root, level)))
    }

    fn compile_scripts(&self, project_root: &Path) -> Result<(), String> {
        let Some(plugins) = plugin_manager::global() else {
            return Err("No scripting languages are loaded".into());
        };
        // The natives the game runs with, which is the editor's copy of them.
        let runtime = pulsar_game::scripting::new_runtime();
        plugins
            .read()
            .compile_scripts(project_root, runtime.natives())
            .map_err(|errors| format!("Scripts failed to compile:\n{errors}"))
    }

    fn start(&self, start: EditorGameStart) -> Result<Box<dyn EditorGame>, String> {
        let content = start
            .content
            .and_then(|content| content.downcast_ref::<Read>().cloned())
            .unwrap_or_default();
        let game = InEditorGame::start(InEditorStart {
            device: start.device,
            queue: start.queue,
            color_format: start.color_format,
            width: start.width,
            height: start.height,
            world: start.world,
            project_root: start.project_root,
            scene_path: start.scene_path,
            level_name: start.level_name,
            view: start.view,
            content,
            output: start.output,
        })?;
        Ok(Box::new(Game(game)))
    }

    fn zone_view(&self, map: &str, world: &pulsar_scenedb::World) -> Result<ZoneView, String> {
        let map = pulsar_game::zones::ZoneMap::read(map).map_err(|error| error.to_string())?;
        let seen = pulsar_game::zones::view(&map, world);
        Ok(ZoneView {
            zones: seen.zones,
            boxes: seen
                .boxes
                .into_iter()
                .map(|part| ZoneBox {
                    zone: part.zone,
                    to_world: part.to_world,
                    min: part.min,
                    max: part.max,
                })
                .collect(),
            problems: seen.problems,
        })
    }
}

struct Game(InEditorGame);

impl EditorGame for Game {
    fn tick(&mut self) {
        self.0.tick();
    }
    fn resize(&mut self, width: u32, height: u32) {
        self.0.resize(width, height);
    }
    fn input(&mut self, event: &InputEvent) {
        self.0.input(event);
    }
    fn fly(&mut self, flight: CameraFlight, paced_hz: f32) {
        self.0.fly(flight, paced_hz);
    }
    fn draw_offscreen(&mut self, width: u32, height: u32) {
        self.0.draw_offscreen(width, height);
    }
    fn has_picture(&self) -> bool {
        self.0.has_picture()
    }
    fn out_texture(&self) -> wgpu::Texture {
        self.0.out_texture()
    }
    fn request(&self, request: &str) -> String {
        self.0.request(request)
    }
    fn control(&mut self, command: u32, arg: u64) -> u64 {
        self.0.control(command, arg)
    }
    fn is_paused(&self) -> bool {
        self.0.is_paused()
    }
    fn quit_requested(&self) -> bool {
        self.0.quit_requested()
    }
    fn draw_failure(&self) -> Option<String> {
        self.0.draw_failure()
    }
    fn take_problems(&mut self) -> Vec<pulsar_events::ScriptProblem> {
        self.0.take_problems()
    }
    fn events_snapshot(&self) -> pulsar_events::EventsSnapshot {
        self.0.events_snapshot()
    }
    fn export_event_bus(&self) -> pulsar_events::gamma::ffi::RawBus {
        self.0.export_event_bus()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_zone_map_is_laid_over_the_level() {
        let map = r#"{"zones": {"east": "a:1", "west": "a:2"},
            "ground": {"z": 0, "below": "west", "above": "east"}}"#;
        let seen = Runtime
            .zone_view(map, &pulsar_scenedb::World::new())
            .expect("a map");
        assert_eq!(seen.zones, ["east", "west"]);
        let parts: Vec<_> = seen.boxes.iter().map(|it| it.zone.as_str()).collect();
        assert_eq!(parts, ["east", "west"]);
    }
}
