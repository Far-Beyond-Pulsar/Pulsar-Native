//! The editor, the game and the packer all read `project.default_map` through
//! the settings database, which only loads keys a schema registers: without the
//! registration the project's choice is silently ignored.

#![expect(clippy::disallowed_methods)]

use engine_fs::virtual_fs;
use engine_state::settings::{global_config, ProjectSettings};

#[test]
fn a_projects_default_map_is_read_from_its_settings_file() {
    pulsar_settings::register_all_settings(global_config());
    let project = std::env::temp_dir().join(format!("pulsar_default_map_{}", std::process::id()));
    let folder = project.join(".pulsar").join("project");
    virtual_fs::create_dir_all(&folder).expect("create the settings folder");
    virtual_fs::write_file(
        &folder.join("project.toml"),
        b"default_map = \"maps/start.level\"\n",
    )
    .expect("write the settings file");

    let settings = ProjectSettings::new(&project).expect("open the project settings");
    let unset = settings.get("project", "default_map");
    settings.load_all();
    let loaded = settings.get("project", "default_map");
    let _ = std::fs::remove_dir_all(&project);

    let text = |value: Option<engine_state::settings::ConfigValue>| {
        value.and_then(|value| value.as_str().ok().map(str::to_owned))
    };
    // Unset is empty, so the usual default level files apply.
    assert_eq!(text(unset).as_deref(), Some(""));
    assert_eq!(text(loaded).as_deref(), Some("maps/start.level"));
}
