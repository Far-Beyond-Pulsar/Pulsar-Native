//! The registration a platform plugin makes, and the calls the editor makes
//! across every registered platform.

use std::ffi::OsString;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use crate::{
    BuildProfile, ConnectedDevice, LaunchRequest, Requirement, RequirementState, RunningGame,
    TargetPlatform, connected_devices,
};

/// The project and target a requirement check or a build is for.
#[derive(Clone, Copy, Debug)]
pub struct TargetContext<'a> {
    pub platform: TargetPlatform,
    pub project_root: &'a Path,
}

/// What Cargo needs to build for a platform.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BuildSettings {
    /// Environment variables for every cargo command of the platform.
    pub env: Vec<(String, String)>,
}

impl BuildSettings {
    /// `ours` for every compiler call of a build for `platform`, after the flags the user's environment gives it.
    pub fn with_rust_flags(platform: TargetPlatform, ours: &[&str]) -> Result<Self, String> {
        Self::rust_flags_over(platform, ours, |name| std::env::var_os(name))
    }

    /// [`Self::with_rust_flags`] over the environment `set` gives.
    fn rust_flags_over(
        platform: TargetPlatform,
        ours: &[&str],
        set: impl Fn(&str) -> Option<OsString>,
    ) -> Result<Self, String> {
        /// What separates the flags in `CARGO_ENCODED_RUSTFLAGS`.
        const SEPARATOR: char = '\x1f';
        let triple = platform
            .triple()
            .ok_or_else(|| format!("{} names no Rust target", platform.label()))?;
        let text = |name: &str| set(name).map(|value| value.to_string_lossy().into_owned());
        // Cargo reads the target's own variable only when no general one is set.
        let general = match (text("CARGO_ENCODED_RUSTFLAGS"), text("RUSTFLAGS")) {
            (Some(encoded), _) => Some((encoded, SEPARATOR)),
            (None, Some(plain)) => Some((plain, ' ')),
            (None, None) => None,
        };
        let variable = match general {
            Some((theirs, separator)) => {
                let flags: Vec<&str> = theirs
                    .split(separator)
                    .filter(|flag| !flag.is_empty())
                    .chain(ours.iter().copied())
                    .collect();
                (
                    "CARGO_ENCODED_RUSTFLAGS".to_owned(),
                    flags.join(&SEPARATOR.to_string()),
                )
            }
            // Cargo joins this with what the project's own configuration says.
            // What the user's environment already holds in it stays.
            None => {
                let variable = format!(
                    "CARGO_TARGET_{}_RUSTFLAGS",
                    triple.replace('-', "_").to_uppercase()
                );
                let mut flags = ours.join(" ");
                if let Some(theirs) = text(&variable).filter(|theirs| !theirs.trim().is_empty()) {
                    flags = format!("{} {flags}", theirs.trim());
                }
                (variable, flags)
            }
        };
        Ok(Self {
            env: vec![variable],
        })
    }
}

/// The game package a build compiled: what Cargo says of it, and what goes with
/// it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GamePackage {
    pub name: String,
    pub version: String,
    /// Its binary target names.
    pub binaries: Vec<String>,
    /// Its library target, when it has one.
    pub library: Option<GameLibrary>,
    /// Its `[package.metadata]`.
    pub metadata: serde_json::Value,
    /// Files no build makes that a shipped game has beside its program, with
    /// their paths there: a plugin's vendor's library, the terms it comes
    /// under.
    pub beside: Vec<(PathBuf, String)>,
}

/// The game package's library target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GameLibrary {
    /// The target name: the artifact is named after it.
    pub name: String,
    /// What Cargo builds it as: `cdylib`, `rlib`, `lib`.
    pub crate_types: Vec<String>,
}

/// What a platform has Cargo build for a target instead of the project's own
/// package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Preparation {
    /// The manifest Cargo is given: a package the platform made around the
    /// project's game, with an entry point of the platform's own.
    pub manifest: PathBuf,
    /// The project's target directory, which the package is built into like
    /// the project itself.
    pub target_dir: PathBuf,
    /// The packages a build names: the made one, and the implementation
    /// libraries it loads while it runs
    /// ([`crate::entry::IMPLEMENTATION_LIBRARIES`]). Empty: the made one alone.
    pub packages: Vec<String>,
}

impl Preparation {
    /// What a cargo command building the package is told.
    pub fn cargo_args(&self) -> Vec<String> {
        let mut args = vec![
            "--manifest-path".to_owned(),
            self.manifest.to_string_lossy().into_owned(),
            "--target-dir".to_owned(),
            self.target_dir.to_string_lossy().into_owned(),
        ];
        for package in &self.packages {
            args.extend(["--package".to_owned(), package.clone()]);
        }
        args
    }
}

/// A finished build to turn into what a device installs.
#[derive(Clone, Debug)]
pub struct PackageRequest {
    pub platform: TargetPlatform,
    pub project_root: PathBuf,
    pub profile: BuildProfile,
    /// The arguments the build gave `cargo build`: target, profile, features
    /// and the configuration's own.
    pub cargo_args: Vec<String>,
    /// The manifest that was built, when the platform's `prepare` made one;
    /// `game` describes its package.
    pub manifest: Option<PathBuf>,
    /// Where Cargo put the platform's binaries.
    pub build_dir: PathBuf,
    pub game: GamePackage,
    /// The packed content, when this build packed it.
    pub content_dir: Option<PathBuf>,
    /// Where the artifact, and what making it needs, go.
    pub output_dir: PathBuf,
}

/// One packaging under way: the artifact it made, or what to show the user.
pub type Packaging = Pin<Box<dyn Future<Output = Result<PathBuf, String>> + Send>>;

/// A finished build to put on a device, or to run here.
#[derive(Clone, Debug)]
pub struct Shipment {
    pub project_root: PathBuf,
    /// What the platform's `package` made of this build; `None` when the
    /// platform has no `package`.
    pub artifact: Option<PathBuf>,
    pub device: ConnectedDevice,
    pub platform: TargetPlatform,
    /// Where Cargo put the platform's binaries.
    pub build_dir: PathBuf,
    /// Where Cargo puts this machine's binaries, in the same profile.
    pub host_dir: PathBuf,
    /// The game's binary names.
    pub names: Vec<String>,
    /// The game package's `[package.metadata]`.
    pub metadata: serde_json::Value,
    /// Start it once installed, and how: the configuration has a run step.
    pub launch: Option<LaunchRequest>,
}

/// How a shipment that did not fail ended.
#[derive(Debug)]
pub enum ShipOutcome {
    Installed,
    /// The platform started the game: awaiting it passes on what it says.
    Running(RunningGame),
    /// Installed, but it could not be started from here, and why.
    NotLaunched(String),
}

/// One look for devices, as a platform runs it.
pub type DeviceScan = Pin<Box<dyn Future<Output = Result<Vec<ConnectedDevice>, String>> + Send>>;

/// One shipment under way. The error is what to show the user.
pub type Shipping = Pin<Box<dyn Future<Output = Result<ShipOutcome, String>> + Send>>;

/// A platform plugin's support for the targets it handles.
pub struct PlatformSupport {
    /// The package that submitted it (`PluginBuilder::origin`).
    pub origin: &'static str,
    /// Stable id: `"android"`.
    pub id: &'static str,
    pub label: &'static str,
    /// Whether this support builds `platform`.
    pub handles: fn(TargetPlatform) -> bool,
    /// What building for the target needs, each found or missing. Runs tools:
    /// call off the UI thread.
    pub requirements: fn(&TargetContext<'_>) -> Vec<Requirement>,
    /// The settings Cargo needs. Called once the requirements are met.
    pub build_settings: fn(&TargetContext<'_>) -> Result<BuildSettings, String>,
    /// Make what Cargo is to build for the target, before every check or build
    /// of it; without it that is the project's own package. Writes files: call
    /// off the UI thread.
    pub prepare: Option<fn(&TargetContext<'_>) -> Result<Preparation, String>>,
    /// The devices of this platform connected now. `Err` is a tool that is
    /// there but failed; a tool that is not installed finds nothing.
    pub devices: Option<fn() -> DeviceScan>,
    /// Turn a finished build into what the platform's devices install. Called
    /// after every successful build of a target; without it the build is what
    /// Cargo left.
    pub package: Option<fn(PackageRequest) -> Packaging>,
    /// Put a finished build on a device this platform found.
    pub ship: Option<fn(Shipment) -> Shipping>,
}

impl pulsar_plugins::Contribution for PlatformSupport {
    const CATEGORY: &'static str = "build.platform";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.into()
    }

    fn label(&self) -> String {
        self.label.into()
    }
}

pulsar_plugins::registration!(PlatformSupport);

/// The support for `platform`, from the enabled platform plugins.
pub fn support_for(platform: TargetPlatform) -> Option<&'static PlatformSupport> {
    pulsar_plugins::registered::<PlatformSupport>().find(|s| (s.handles)(platform))
}

/// Check what `context`'s target needs and give the settings to build it
/// with, so a build with something missing stops before Cargo, saying what.
/// A target no plugin handles is built with plain Cargo.
pub fn preflight(context: &TargetContext<'_>) -> Result<BuildSettings, String> {
    match support_for(context.platform) {
        Some(support) => checked(support, context),
        None => Ok(BuildSettings::default()),
    }
}

fn checked(
    support: &PlatformSupport,
    context: &TargetContext<'_>,
) -> Result<BuildSettings, String> {
    let missing: Vec<String> = (support.requirements)(context)
        .into_iter()
        .filter_map(|requirement| match requirement.state {
            RequirementState::Missing { problem, remedy } => {
                Some(format!("{}: {problem}\n    {remedy}", requirement.name))
            }
            _ => None,
        })
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} cannot be built on this machine yet:\n\n{}",
            context.platform.label(),
            missing.join("\n")
        ));
    }
    (support.build_settings)(context)
}

/// The settings Cargo needs for `context`'s target, without checking its
/// requirements: for a build for this machine, where Cargo itself says what
/// is missing. A target no plugin handles needs none.
pub fn build_settings(context: &TargetContext<'_>) -> Result<BuildSettings, String> {
    match support_for(context.platform) {
        Some(support) => (support.build_settings)(context),
        None => Ok(BuildSettings::default()),
    }
}

/// What one platform's look found.
#[derive(Clone, Debug)]
pub struct Scan {
    /// The platform support that looked.
    pub source: &'static str,
    pub found: Result<Vec<ConnectedDevice>, String>,
}

/// Start a look by every registered platform and mark it in the device list.
/// Each future adds its platform's devices to [`connected_devices`] as soon as
/// it has them; await them on a background executor, together. `None` while a
/// scan is already running.
pub fn scan() -> Option<Vec<Pin<Box<dyn Future<Output = ()> + Send>>>> {
    let sources: Vec<(&'static str, fn() -> DeviceScan)> =
        pulsar_plugins::registered::<PlatformSupport>()
            .filter_map(|support| Some((support.id, support.devices?)))
            .collect();
    let devices = connected_devices();
    let ids: Vec<&'static str> = sources.iter().map(|(id, _)| *id).collect();
    if !devices.update(|d| d.begin_scan(&ids)) {
        return None;
    }
    Some(
        sources
            .into_iter()
            .map(|(source, look)| {
                let devices = devices.clone();
                let looking = look();
                Box::pin(async move {
                    let found = looking.await;
                    if let Err(problem) = &found {
                        tracing::warn!("[devices] {source}: {problem}");
                    }
                    devices.update(|d| d.add(Scan { source, found }));
                }) as Pin<Box<dyn Future<Output = ()> + Send>>
            })
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn support(requirements: fn(&TargetContext<'_>) -> Vec<Requirement>) -> PlatformSupport {
        PlatformSupport {
            origin: "test",
            id: "test",
            label: "Test",
            handles: |_| true,
            requirements,
            build_settings: |_| {
                Ok(BuildSettings {
                    env: vec![("CC".into(), "found".into())],
                })
            },
            prepare: None,
            devices: None,
            package: None,
            ship: None,
        }
    }

    fn context() -> TargetContext<'static> {
        TargetContext {
            platform: TargetPlatform::AndroidAarch64,
            project_root: Path::new("."),
        }
    }

    #[test]
    fn something_missing_stops_the_build_and_says_how_to_get_it() {
        let support = support(|_| {
            vec![
                Requirement::met("SDK", "here"),
                Requirement::missing("NDK", "not found", "install it"),
            ]
        });
        let error = checked(&support, &context()).unwrap_err();
        assert!(error.contains("NDK: not found"), "{error}");
        assert!(error.contains("install it"), "{error}");
        assert!(!error.contains("SDK:"), "{error}");
    }

    #[test]
    fn what_could_not_be_checked_does_not_stop_a_build() {
        let support = support(|_| vec![Requirement::unknown("Rust target", "no rustup")]);
        assert_eq!(checked(&support, &context()).unwrap().env.len(), 1);
    }

    #[test]
    fn our_flags_follow_the_ones_the_user_set() {
        let platform = TargetPlatform::LinuxX86_64Gnu;
        let flags = |set: &dyn Fn(&str) -> Option<OsString>| {
            let mut made =
                BuildSettings::rust_flags_over(platform, &["-Ca=b", "-Cc=d"], set).unwrap();
            made.env.remove(0)
        };
        let target = "CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS";
        assert_eq!(
            flags(&|_| None),
            (target.to_owned(), "-Ca=b -Cc=d".to_owned())
        );
        let theirs = |name: &str| (name == target).then(|| OsString::from("-Ctarget-cpu=native"));
        assert_eq!(flags(&theirs).1, "-Ctarget-cpu=native -Ca=b -Cc=d");
        // Cargo would no longer read the target's variable.
        let general = |name: &str| (name == "RUSTFLAGS").then(|| OsString::from("-Cdebuginfo=0"));
        assert_eq!(
            flags(&general),
            (
                "CARGO_ENCODED_RUSTFLAGS".to_owned(),
                "-Cdebuginfo=0\u{1f}-Ca=b\u{1f}-Cc=d".to_owned()
            )
        );
    }
}
