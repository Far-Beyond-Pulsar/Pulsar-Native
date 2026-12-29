//! The foliage front page over every plugin's groups: what each choice sets in the groups of other
//! plugins, and what becomes of a project saved before the choices and the display-pixel sizes existed.

#![expect(clippy::disallowed_methods)]

// The project's settings groups come from every plugin.
use installed_plugins as _;

use engine_backend::subsystems::render::helio_renderer::project_settings;
use engine_state::settings::{global_config, renderer_settings, ConfigValue, ProjectSettings};
use helio::helio_settings::{HostValues, Resolved};

/// One settings database a process: the tests here take turns and start from the defaults.
fn fresh() -> std::sync::MutexGuard<'static, ()> {
    static TURN: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let turn = TURN.lock().unwrap_or_else(|p| p.into_inner());
    pulsar_settings::project::register_all(global_config());
    for group in renderer_settings::groups() {
        let handle = global_config()
            .owner_handle("project", group.key)
            .expect("registered");
        for setting in group.settings {
            handle.reset_to_default(setting.key).expect("a default");
        }
    }
    turn
}

fn group(key: &str) -> Resolved {
    let group = renderer_settings::groups()
        .into_iter()
        .find(|group| group.key == key)
        .unwrap_or_else(|| panic!("the `{key}` settings group is registered"));
    project_settings::resolved(group)
}

fn set(owner: &str, key: &str, value: impl Into<ConfigValue>) {
    renderer_settings::set(global_config(), owner, key, value.into())
        .unwrap_or_else(|e| panic!("{owner}.{key}: {e}"));
}

/// Every setting that follows a choice finds it, has a value for each of its options, and by default
/// has the one the choice gives.
#[test]
fn every_choice_leads_what_follows_it() {
    let _turn = fresh();
    let groups = renderer_settings::groups();
    let host = HostValues {
        groups: &groups,
        stored: &|_, _| None,
    };
    assert_eq!(host.faults(), Vec::<String>::new());
}

#[test]
fn the_overall_quality_reaches_the_other_plugins_groups() {
    let _turn = fresh();
    let read = || {
        let (impostors, clade, foliage) = (group("impostors"), group("clade"), group("foliage"));
        (
            impostors.number("switch_size"),
            impostors.number("dissolve_band"),
            clade.number("level_error"),
            foliage.number("far_point_size"),
            impostors.number("views_per_ray"),
            foliage.text("quality").to_string(),
        )
    };
    assert_eq!(read(), (680.0, 0.0, 0.67, 2.7, 3.0, "medium".into()));
    set("foliage", "overall", "ultra");
    assert_eq!(read(), (340.0, 0.25, 0.33, 1.3, 3.0, "ultra".into()));
    set("foliage", "overall", "low");
    assert_eq!(read(), (900.0, 0.0, 1.35, 4.0, 2.0, "low".into()));

    // One value set by hand, two choices down: it counts, and nothing else moves.
    set("impostors", "switch_size", 800.0);
    assert_eq!(read(), (800.0, 0.0, 1.35, 4.0, 2.0, "low".into()));
    let foliage = group("foliage");
    assert_eq!(
        (foliage.text("overall"), foliage.text("simplify_distance")),
        ("custom", "custom")
    );
    assert_eq!(
        (foliage.text("near_detail"), foliage.text("handover")),
        ("low", "instant")
    );
}

/// The project that started this: a band of 2, sizes in render pixels at half scale. Its sizes keep their
/// place on its screen, the band ends where it makes sense, everything else stays, and a second load of what
/// was saved changes nothing.
#[test]
fn a_project_from_before_keeps_its_look() {
    let _turn = fresh();
    let root = std::env::temp_dir().join(format!("pulsar_foliage_settings_{}", std::process::id()));
    let files = root.join(".pulsar").join("project");
    std::fs::create_dir_all(&files).unwrap();
    let write = |owner: &str, text: &str| {
        std::fs::write(files.join(format!("{owner}.toml")), text).unwrap()
    };
    write("rendering", "tsr_quality = \"performance\"\n");
    write("impostors", "switch_pixels = 400.0\ndissolve_band = 2.0\nmip_bias = -0.5\nmax_march_steps = 64\nmine = 1\n");
    write(
        "foliage",
        "far_point_pixels = 3.0\nquality = \"high\"\nnear_max_plants = 4096.0\n",
    );
    write(
        "virtual_geometry",
        "mode = \"off\"\ntau_pixels = 2.0\npage_budget_mb = 1024\n",
    );
    let project = ProjectSettings::new(&root).expect("the project's settings store");

    let check = |when: &str| {
        let (impostors, foliage, vg) = (
            group("impostors"),
            group("foliage"),
            group("virtual_geometry"),
        );
        assert_eq!(
            impostors.number("switch_size"),
            800.0,
            "{when}: 400 render pixels at half scale"
        );
        assert_eq!(impostors.number("dissolve_band"), 0.5, "{when}");
        assert_eq!(impostors.number("mip_bias"), -0.5, "{when}");
        assert_eq!(foliage.number("far_point_size"), 6.0, "{when}");
        assert_eq!(foliage.text("quality"), "high", "{when}");
        assert_eq!(foliage.number("near_max_plants"), 4096.0, "{when}");
        assert_eq!(foliage.text("overall"), "custom", "{when}");
        assert_eq!(
            foliage.text("near_detail"),
            "medium",
            "{when}: nothing of it was stored"
        );
        assert_eq!(vg.text("mode"), "off", "{when}");
        assert_eq!(
            (vg.number("shape_error"), vg.number("page_budget_mb")),
            (4.0, 1024.0),
            "{when}"
        );
    };
    project.load_all();
    check("loaded");
    project.save_all().expect("saved");
    let saved = std::fs::read_to_string(files.join("impostors.toml")).unwrap();
    assert!(
        !saved.contains("switch_pixels") && saved.contains("switch_size") && saved.contains("mine"),
        "{saved}"
    );
    let before: Vec<_> = ["impostors", "foliage", "virtual_geometry"]
        .map(|owner| std::fs::read_to_string(files.join(format!("{owner}.toml"))).unwrap())
        .into();

    drop(_turn);
    let _turn = fresh();
    project.load_all();
    check("loaded again");
    assert_eq!(
        project.save_changed().expect("saved"),
        Vec::<String>::new(),
        "nothing left to convert"
    );
    let after: Vec<_> = ["impostors", "foliage", "virtual_geometry"]
        .map(|owner| std::fs::read_to_string(files.join(format!("{owner}.toml"))).unwrap())
        .into();
    assert_eq!(before, after);
    let _ = std::fs::remove_dir_all(&root);
}
