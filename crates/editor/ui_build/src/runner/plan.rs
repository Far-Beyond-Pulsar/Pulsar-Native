//! Turning a [`BuildConfiguration`] into the ordered cargo commands it means.
//!
//! This is pure: no processes, no UI. The runner executes a [`Plan`]; the
//! configurator shows one as a live preview, so what you see is what runs.

use engine_state::build_config::{BuildConfiguration, BuildProfile, TargetPlatform};
use rust_i18n::t;

use crate::text::platform_label;

/// One cargo command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invocation {
    /// `build`, `check`, `run`, `update`, `clean`.
    pub subcommand: &'static str,
    pub args: Vec<String>,
    pub envs: Vec<(String, String)>,
}

impl Invocation {
    fn new(subcommand: &'static str) -> Self {
        Self {
            subcommand,
            args: Vec::new(),
            envs: Vec::new(),
        }
    }

    /// The command line, for display.
    pub fn display(&self) -> String {
        let mut line = format!("cargo {}", self.subcommand);
        for arg in &self.args {
            line.push(' ');
            if arg.contains(char::is_whitespace) {
                line.push_str(&format!("{arg:?}"));
            } else {
                line.push_str(arg);
            }
        }
        line
    }
}

/// One step of a build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Step {
    /// Regenerate engine-owned core project files before invoking Cargo.
    RegenerateCoreProjectFiles,
    Update(Invocation),
    Clean(Invocation),
    Check {
        platform: Option<TargetPlatform>,
        invocation: Invocation,
    },
    /// Cook the project and pack it into the pak set in the `Content/`
    /// folder next to where `platform`'s build puts the game binary, before
    /// that build: the binary then runs its packed content.
    PackContent {
        platform: Option<TargetPlatform>,
        profile: BuildProfile,
    },
    Build {
        platform: Option<TargetPlatform>,
        invocation: Invocation,
    },
    Run {
        platform: Option<TargetPlatform>,
        invocation: Invocation,
    },
}

impl Step {
    /// What it is doing, for status text.
    pub fn title(&self) -> String {
        let title = match self {
            Self::RegenerateCoreProjectFiles => t!("Build.Step.RegenerateCoreProjectFiles"),
            Self::Update(_) => t!("Build.Step.Update"),
            Self::Clean(_) => t!("Build.Step.Clean"),
            Self::Check { platform: None, .. } => t!("Build.Step.Check"),
            Self::PackContent { platform: None, .. } => t!("Build.Step.PackContent"),
            Self::PackContent {
                platform: Some(p), ..
            } => t!("Build.Step.PackContentFor", platform = platform_label(*p)),
            Self::Build { platform: None, .. } => t!("Build.Step.Build"),
            Self::Run { platform: None, .. } => t!("Build.Step.Run"),
            Self::Check {
                platform: Some(p), ..
            } => t!("Build.Step.CheckFor", platform = platform_label(*p)),
            Self::Build {
                platform: Some(p), ..
            } => t!("Build.Step.BuildFor", platform = platform_label(*p)),
            Self::Run {
                platform: Some(p), ..
            } => t!("Build.Step.RunFor", platform = platform_label(*p)),
        };
        title.to_string()
    }

    pub fn invocation(&self) -> Option<&Invocation> {
        match self {
            Self::RegenerateCoreProjectFiles | Self::PackContent { .. } => None,
            Self::Update(i) | Self::Clean(i) => Some(i),
            Self::Check { invocation, .. }
            | Self::Build { invocation, .. }
            | Self::Run { invocation, .. } => Some(invocation),
        }
    }

    /// Relative share of the progress bar. The game launch is not part of it:
    /// the bar is full when the build ends.
    fn weight(&self) -> u32 {
        match self {
            Self::RegenerateCoreProjectFiles => 2,
            Self::Update(_) => 12,
            Self::Clean(_) => 8,
            Self::Check { .. } => 20,
            Self::PackContent { .. } => 15,
            Self::Build { .. } => 60,
            Self::Run { .. } => 0,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub profile: BuildProfile,
    pub steps: Vec<Step>,
    /// Things the user should know that do not stop the build.
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanError {
    /// Every step is switched off.
    NoSteps,
    /// A selected platform cannot be built with cargo here.
    UnbuildablePlatform(TargetPlatform),
}

impl std::fmt::Display for PlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoSteps => f.write_str(&t!("Build.Plan.NoSteps")),
            Self::UnbuildablePlatform(p) => f.write_str(&t!(
                "Build.Plan.UnbuildablePlatform",
                platform = platform_label(*p)
            )),
        }
    }
}

impl Plan {
    /// Whether it packs content for the build for this machine.
    pub fn packs_host(&self) -> bool {
        self.steps
            .iter()
            .any(|step| matches!(step, Step::PackContent { platform: None, .. }))
    }

    /// Whether it packs content for `platform`.
    pub fn packs(&self, platform: TargetPlatform) -> bool {
        self.steps.iter().any(
            |step| matches!(step, Step::PackContent { platform: Some(p), .. } if *p == platform),
        )
    }
}

/// Split a command-line fragment into arguments, honouring single and double
/// quotes. An unterminated quote runs to the end.
pub fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut started = false;
    for ch in text.chars() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some(_) => current.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
                started = true;
            }
            None if ch.is_whitespace() => {
                if started || !current.is_empty() {
                    args.push(std::mem::take(&mut current));
                    started = false;
                }
            }
            None => current.push(ch),
        }
    }
    if started || !current.is_empty() {
        args.push(current);
    }
    args
}

/// Feature names from a comma / space separated list, without repeats.
pub fn parse_features(text: &str) -> Vec<String> {
    let mut features: Vec<String> = Vec::new();
    for feature in text.split(|c: char| c == ',' || c.is_whitespace()) {
        let feature = feature.trim();
        if !feature.is_empty() && !features.iter().any(|f| f == feature) {
            features.push(feature.to_owned());
        }
    }
    features
}

/// The arguments shared by check / build / run for one platform.
fn common_args(
    config: &BuildConfiguration,
    platform: Option<TargetPlatform>,
    hot_reload: bool,
) -> Vec<String> {
    let mut args: Vec<String> = config
        .profile
        .cargo_args()
        .iter()
        .map(|s| s.to_string())
        .collect();
    if let Some(triple) = platform.and_then(TargetPlatform::triple) {
        args.push("--target".into());
        args.push(triple.into());
    }
    let mut features = parse_features(&config.features);
    if hot_reload {
        features.push(pulsar_hot_reload::FEATURE.to_owned());
    }
    if !features.is_empty() {
        args.push("--features".into());
        args.push(features.join(","));
    }
    args.extend(split_args(&config.extra_args));
    args
}

const STRIP: &str = "CARGO_PROFILE_RELEASE_STRIP";

/// Whether the program's debug symbols are in a file beside it, a `.pdb`, and
/// never in the program. Stripping would then only mean that nobody has them,
/// and a player's crash report (`pulsar_game::crash_report`) needs them.
fn symbols_are_a_file(platform: Option<TargetPlatform>) -> bool {
    match platform.and_then(TargetPlatform::triple) {
        Some(triple) => triple.ends_with("-msvc"),
        None => cfg!(target_env = "msvc"),
    }
}

fn cargo(
    subcommand: &'static str,
    config: &BuildConfiguration,
    platform: Option<TargetPlatform>,
    hot_reload: bool,
) -> Invocation {
    let mut invocation = Invocation::new(subcommand);
    invocation.args = common_args(config, platform, hot_reload);
    invocation.envs = config
        .profile
        .cargo_env()
        .iter()
        .filter(|(variable, _)| *variable != STRIP || !symbols_are_a_file(platform))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    invocation
}

/// Expand `config` into steps. `host` is the platform this machine runs, used
/// to decide which build can be launched.
///
/// Order: optional project regeneration, update, clean (once each), then for every platform check
/// and/or build, then run once for the first platform this machine can run.
pub fn plan(config: &BuildConfiguration, host: Option<TargetPlatform>) -> Result<Plan, PlanError> {
    plan_with(config, host, true)
}

/// A plan for a remote device: everything a normal plan does, except that a
/// `run` step is not turned into a local launch (the runner ships to the
/// device after the build instead).
pub fn plan_for_remote(
    config: &BuildConfiguration,
    host: Option<TargetPlatform>,
) -> Result<Plan, PlanError> {
    plan_with(config, host, false)
}

fn plan_with(
    config: &BuildConfiguration,
    host: Option<TargetPlatform>,
    launch_on_host: bool,
) -> Result<Plan, PlanError> {
    let steps = config.steps.normalized();
    if !steps.any() {
        return Err(PlanError::NoSteps);
    }

    let needs_cargo_target = steps.check || steps.build;
    if needs_cargo_target && let Some(&bad) = config.platforms.iter().find(|p| !p.is_buildable()) {
        return Err(PlanError::UnbuildablePlatform(bad));
    }

    // No platforms selected means "this machine": cargo's default target.
    let targets: Vec<Option<TargetPlatform>> = if config.platforms.is_empty() {
        vec![None]
    } else {
        config.platforms.iter().copied().map(Some).collect()
    };

    let mut plan = Plan {
        profile: config.profile,
        steps: Vec::new(),
        warnings: Vec::new(),
    };

    // The game started here takes changed code; what is built beside it for
    // elsewhere does not.
    let runnable = targets
        .iter()
        .copied()
        .find(|p| p.is_none() || *p == host)
        .filter(|_| steps.run && launch_on_host);
    let hot_reload = |platform| config.hot_reloads() && runnable == Some(platform);

    if steps.regenerate_core_project_files {
        plan.steps.push(Step::RegenerateCoreProjectFiles);
    }
    if steps.update {
        plan.steps.push(Step::Update(Invocation::new("update")));
    }
    if steps.clean {
        plan.steps.push(Step::Clean(Invocation::new("clean")));
    }
    for &platform in &targets {
        if steps.check {
            plan.steps.push(Step::Check {
                platform,
                invocation: cargo("check", config, platform, hot_reload(platform)),
            });
        }
        if steps.packs() {
            plan.steps.push(Step::PackContent {
                platform,
                profile: config.profile,
            });
        }
        if steps.build {
            plan.steps.push(Step::Build {
                platform,
                invocation: cargo("build", config, platform, hot_reload(platform)),
            });
        }
    }
    if steps.run && launch_on_host {
        match runnable {
            Some(platform) => plan.steps.push(Step::Run {
                platform,
                invocation: cargo("run", config, platform, hot_reload(platform)),
            }),
            None => plan.warnings.push(t!("Build.Plan.RunSkipped").to_string()),
        }
    }
    Ok(plan)
}

/// The progress-bar range `(from, to)` of each step, in percent, in step order.
/// Ranges are contiguous and end at 100; a step with no weight gets an empty
/// range at the end.
pub fn progress_ranges(plan: &Plan) -> Vec<(u32, u32)> {
    let total: u32 = plan.steps.iter().map(Step::weight).sum();
    let percent = |done: u32| (done * 100).checked_div(total).unwrap_or(100);
    let mut done = 0;
    let mut ranges = Vec::with_capacity(plan.steps.len());
    for step in &plan.steps {
        let from = percent(done);
        done += step.weight();
        let to = percent(done);
        ranges.push((from, to));
    }
    ranges
}

#[cfg(test)]
mod tests;
