//! `plan`'s tests: step order, progress ranges, and how a plan treats
//! this machine.

use super::*;
use engine_state::build_config::{BuildProfile, BuildSteps};

fn config(steps: BuildSteps) -> BuildConfiguration {
    let mut c = BuildConfiguration::new("t");
    c.steps = steps;
    c
}

fn kinds(plan: &Plan) -> Vec<&'static str> {
    plan.steps
        .iter()
        .map(|s| match s {
            Step::RegenerateCoreProjectFiles => "regenerate_core_project_files",
            Step::Update(_) => "update",
            Step::Clean(_) => "clean",
            Step::Check { .. } => "check",
            Step::PackContent { .. } => "pack_content",
            Step::Build { .. } => "build",
            Step::Run { .. } => "run",
        })
        .collect()
}

const WIN: Option<TargetPlatform> = Some(TargetPlatform::WindowsX86_64Msvc);

/// The plan's (first) build command.
fn build_of(plan: &Plan) -> &Invocation {
    plan.steps
        .iter()
        .find_map(|s| match s {
            Step::Build { invocation, .. } => Some(invocation),
            _ => None,
        })
        .expect("a build step")
}

#[test]
fn steps_run_in_a_fixed_order() {
    let c = config(BuildSteps {
        update: true,
        clean: true,
        regenerate_core_project_files: true,
        pack_content: true,
        check: true,
        build: true,
        run: true,
        hot_reload: false,
    });
    let p = plan(&c, WIN).unwrap();
    assert_eq!(
        kinds(&p),
        [
            "regenerate_core_project_files",
            "update",
            "clean",
            "check",
            "pack_content",
            "build",
            "run"
        ]
    );
}

#[test]
fn content_is_packed_before_each_platform_is_built_and_only_with_a_build() {
    let mut c = config(BuildSteps {
        pack_content: true,
        check: true,
        build: true,
        ..Default::default()
    });
    c.platforms = vec![
        TargetPlatform::WindowsX86_64Msvc,
        TargetPlatform::LinuxX86_64Gnu,
    ];
    let p = plan(&c, WIN).unwrap();
    assert_eq!(
        kinds(&p),
        [
            "check",
            "pack_content",
            "build",
            "check",
            "pack_content",
            "build"
        ]
    );
    let check_only = config(BuildSteps {
        pack_content: true,
        check: true,
        ..Default::default()
    });
    assert_eq!(kinds(&plan(&check_only, WIN).unwrap()), ["check"]);
}

#[test]
fn nothing_enabled_is_an_error() {
    assert_eq!(
        plan(&config(BuildSteps::default()), WIN),
        Err(PlanError::NoSteps)
    );
}

#[test]
fn run_alone_still_builds() {
    let p = plan(
        &config(BuildSteps {
            run: true,
            ..Default::default()
        }),
        WIN,
    )
    .unwrap();
    assert_eq!(kinds(&p), ["build", "run"]);
}

#[test]
fn profile_target_features_and_extras_reach_cargo() {
    let mut c = config(BuildSteps::just_build());
    c.profile = BuildProfile::Release;
    c.platforms = vec![TargetPlatform::LinuxX86_64Gnu];
    c.features = "a, b  a".into();
    c.extra_args = r#"--locked --config "build.jobs=4""#.into();
    let p = plan(&c, WIN).unwrap();
    let invocation = build_of(&p);
    assert_eq!(
        invocation.display(),
        r#"cargo build --release --target x86_64-unknown-linux-gnu --features a,b --locked --config build.jobs=4"#
    );
}

#[test]
fn debug_has_no_profile_flag_and_shipping_sets_the_release_overrides() {
    let mut c = config(BuildSteps::just_build());
    c.profile = BuildProfile::Debug;
    let p = plan(&c, WIN).unwrap();
    let invocation = build_of(&p);
    assert_eq!(invocation.display(), "cargo build");
    assert!(invocation.envs.is_empty());

    c.profile = BuildProfile::Shipping;
    let p = plan(&c, WIN).unwrap();
    assert!(build_of(&p).args.contains(&"--release".to_string()));
    let lto = |p: &Plan| {
        build_of(p)
            .envs
            .iter()
            .any(|(k, v)| k == "CARGO_PROFILE_RELEASE_LTO" && v == "fat")
    };
    let mut built_for = |platform| {
        c.platforms = vec![platform];
        lto(&plan(&c, WIN).unwrap())
    };
    assert!(built_for(TargetPlatform::LinuxX86_64Gnu));
    // A Windows game with link-time optimisation does not link.
    assert!(!built_for(TargetPlatform::WindowsX86_64Msvc));
}

/// A Windows program's symbols are a file of their own, which reading a crash
/// report needs; elsewhere they are in the program, and go.
#[test]
fn shipping_strips_only_symbols_that_are_in_the_program() {
    let strips = |platform| {
        let mut c = config(BuildSteps::just_build());
        c.profile = BuildProfile::Shipping;
        c.platforms = vec![platform];
        let p = plan(&c, WIN).unwrap();
        let envs = &build_of(&p).envs;
        envs.iter().any(|(k, _)| k == "CARGO_PROFILE_RELEASE_STRIP")
    };
    assert!(!strips(TargetPlatform::WindowsX86_64Msvc));
    assert!(strips(TargetPlatform::LinuxX86_64Gnu));
}

#[test]
fn each_platform_is_built_in_turn_and_clean_happens_once() {
    let mut c = config(BuildSteps {
        clean: true,
        check: true,
        build: true,
        ..Default::default()
    });
    c.platforms = vec![
        TargetPlatform::WindowsX86_64Msvc,
        TargetPlatform::LinuxX86_64Gnu,
    ];
    let p = plan(&c, WIN).unwrap();
    assert_eq!(kinds(&p), ["clean", "check", "build", "check", "build"]);
}

#[test]
fn run_launches_the_first_platform_this_machine_can_run() {
    let mut c = config(BuildSteps {
        build: true,
        run: true,
        ..Default::default()
    });
    c.platforms = vec![
        TargetPlatform::LinuxX86_64Gnu,
        TargetPlatform::WindowsX86_64Msvc,
    ];
    let p = plan(&c, WIN).unwrap();
    let Some(Step::Run { platform, .. }) = p.steps.last() else {
        panic!("no run step")
    };
    assert_eq!(*platform, WIN);
    assert!(p.warnings.is_empty());
}

#[test]
fn only_the_game_started_here_is_built_for_hot_reload() {
    let mut c = config(BuildSteps {
        build: true,
        run: true,
        hot_reload: true,
        ..Default::default()
    });
    c.features = "extra".into();
    c.platforms = vec![
        TargetPlatform::LinuxX86_64Gnu,
        TargetPlatform::WindowsX86_64Msvc,
    ];
    let features = |plan: &Plan| -> Vec<bool> {
        plan.steps
            .iter()
            .filter_map(Step::invocation)
            .map(|i| i.args.iter().any(|arg| arg == "extra,hot-reload"))
            .collect()
    };
    assert_eq!(features(&plan(&c, WIN).unwrap()), [false, true, true]);
    assert_eq!(features(&plan_for_remote(&c, WIN).unwrap()), [false, false]);
    c.profile = BuildProfile::Shipping;
    assert_eq!(features(&plan(&c, WIN).unwrap()), [false, false, false]);
}

#[test]
fn run_is_skipped_with_a_warning_when_nothing_runs_here() {
    let mut c = config(BuildSteps {
        build: true,
        run: true,
        ..Default::default()
    });
    c.platforms = vec![TargetPlatform::LinuxX86_64Gnu];
    let p = plan(&c, WIN).unwrap();
    assert_eq!(kinds(&p), ["build"]);
    assert_eq!(p.warnings.len(), 1);
}

#[test]
fn a_remote_plan_builds_but_does_not_launch_locally() {
    let mut c = config(BuildSteps {
        build: true,
        run: true,
        ..Default::default()
    });
    c.platforms = vec![TargetPlatform::AndroidAarch64];
    let p = plan_for_remote(&c, WIN).unwrap();
    assert_eq!(kinds(&p), ["build"]);
    assert!(p.warnings.is_empty());
}

#[test]
fn the_machine_default_always_runs() {
    let c = config(BuildSteps {
        build: true,
        run: true,
        ..Default::default()
    });
    // Even on a host we do not recognise.
    let p = plan(&c, None).unwrap();
    assert!(matches!(
        p.steps.last(),
        Some(Step::Run { platform: None, .. })
    ));
}

#[test]
fn a_console_cannot_be_built_but_update_and_clean_do_not_care() {
    let mut c = config(BuildSteps::just_build());
    c.platforms = vec![TargetPlatform::PlayStationPs5];
    assert_eq!(
        plan(&c, WIN),
        Err(PlanError::UnbuildablePlatform(
            TargetPlatform::PlayStationPs5
        ))
    );

    let c2 = {
        let mut c2 = config(BuildSteps {
            update: true,
            ..Default::default()
        });
        c2.platforms = vec![TargetPlatform::PlayStationPs5];
        c2
    };
    assert!(plan(&c2, WIN).is_ok());
}

#[test]
fn quoted_arguments_stay_together() {
    assert_eq!(split_args(r#"a "b c" 'd e' f"#), ["a", "b c", "d e", "f"]);
    assert_eq!(split_args("  "), Vec::<String>::new());
    assert_eq!(split_args(r#"x "unterminated y"#), ["x", "unterminated y"]);
    assert_eq!(split_args(r#"empty "" end"#), ["empty", "", "end"]);
}

#[test]
fn features_split_on_commas_and_spaces_without_repeats() {
    assert_eq!(parse_features("a,b c ,, a"), ["a", "b", "c"]);
    assert!(parse_features("  ").is_empty());
}

#[test]
fn progress_ranges_are_contiguous_and_end_at_100() {
    let c = config(BuildSteps {
        update: true,
        clean: true,
        regenerate_core_project_files: true,
        pack_content: true,
        check: true,
        build: true,
        run: true,
        hot_reload: false,
    });
    let p = plan(&c, WIN).unwrap();
    let ranges = progress_ranges(&p);
    assert_eq!(ranges.len(), p.steps.len());
    assert_eq!(ranges.first().unwrap().0, 0);
    for pair in ranges.windows(2) {
        assert_eq!(pair[0].1, pair[1].0, "gap between steps");
    }
    // The launch has no share: it starts and ends at 100.
    assert_eq!(*ranges.last().unwrap(), (100, 100));
    assert_eq!(ranges[ranges.len() - 2].1, 100);
}
