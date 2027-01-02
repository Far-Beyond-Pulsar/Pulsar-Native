//! `pulsar`: the Pulsar command-line tool.
//!
//! ```text
//! pulsar package --project <dir> --out <dir> [--profile dev|shipping] [--target <triple>]
//!                [--loose] [--skip-build] [--startup-level <path>] [--report <file>]
//!                [--allow-project-plugins] [--allow-packages]
//! pulsar build-scripts --project <dir> [--profile dev|shipping]
//! pulsar add <owner/repository> [--version 1.4.0 | --rev <commit>] [--folder <dir>] [--id <id>]
//!            [--with-code]
//! pulsar allow <id> [--yes [--try-anyway]]
//! pulsar update [<id>]
//! pulsar remove <id>
//! pulsar restore [--locked]
//! pulsar new-package <folder> --id <id>
//! pulsar check-package <folder>
//! ```
//!
//! The package commands work on `--project`, the current folder without it.
//! Nothing from a package is built until its native code is allowed: by `allow
//! --yes`, after `add --with-code` or `allow` listed what it compiles, or, for
//! one run, by `--allow-packages`, as far as Pulsar.lock names it.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::path::PathBuf;

use clap::{Parser, Subcommand};
use package_manager::AddRequest;
use pulsar_content::BuildProfile;

#[derive(Parser)]
#[command(name = "pulsar", version, about = "Pulsar engine command-line tool")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Package a project as a standalone game: compile scripts, cook
    /// levels and assets into the pak set in Content/, build the executable.
    Package {
        /// The project directory.
        #[arg(long)]
        project: PathBuf,
        /// Output directory (gets the executable and Content/).
        #[arg(long)]
        out: PathBuf,
        /// Script limits and checks: `dev` or `shipping`.
        #[arg(long, default_value = "shipping")]
        profile: BuildProfile,
        /// Plugin cook tradeoff: `fast` for iteration or `optimized` for runtime output.
        #[arg(long, default_value = "optimized")]
        optimization: String,
        /// Rust target triple of the game executable (default: host).
        #[arg(long)]
        target: Option<String>,
        /// Write Content/ as loose files instead of a pak set.
        #[arg(long)]
        loose: bool,
        /// Package content only; do not build the executable.
        #[arg(long)]
        skip_build: bool,
        /// Package the game's dedicated server instead of the game: a program
        /// with no window and no renderer, and content without textures,
        /// materials and sounds.
        #[arg(long)]
        server: bool,
        /// Build the project's own plugins (extensions/) and remember that
        /// this machine allows them. They are native code that runs with your
        /// rights.
        #[arg(long)]
        allow_project_plugins: bool,
        /// For this run only, build the plugins of exactly the packages
        /// Pulsar.lock names, with no crate from outside the engine that it
        /// does not list (for build machines). They are native code that runs
        /// with your rights.
        #[arg(long)]
        allow_packages: bool,
        /// Startup level, project-relative (default: Pulsar/project.json's,
        /// then the editor's default map).
        #[arg(long)]
        startup_level: Option<String>,
        /// Engine built-in assets directory (default: this engine's assets/).
        #[arg(long)]
        engine_assets: Option<PathBuf>,
        /// Also write the package report (JSON) here.
        #[arg(long)]
        report: Option<PathBuf>,
    },
    /// Compile every script class of a project headlessly and check that
    /// each links against the engine. Exits non-zero on errors.
    BuildScripts {
        #[arg(long)]
        project: PathBuf,
        #[arg(long, default_value = "dev")]
        profile: BuildProfile,
    },
    /// Add a package from a GitHub repository, or change the version of one.
    Add {
        /// `owner/repository` or its https://github.com address.
        repository: String,
        /// The release to add (default: the newest this engine can use).
        #[arg(long, conflicts_with = "rev")]
        version: Option<String>,
        /// A commit to pin instead of a release.
        #[arg(long)]
        rev: Option<String>,
        /// The folder of the repository that holds the package.
        #[arg(long)]
        folder: Option<String>,
        /// Which package, when the repository releases several.
        #[arg(long)]
        id: Option<String>,
        /// Also add a package with plugins: native code that runs with your
        /// rights. What they compile is printed; nothing is built until `allow
        /// <id> --yes`.
        #[arg(long)]
        with_code: bool,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Find packages on the shared list by words in what it says of them, or
    /// show the whole list.
    Search {
        words: Vec<String>,
        /// Read the list from GitHub even when that was done within the hour.
        #[arg(long)]
        refresh: bool,
    },
    /// Show what a package from a GitHub repository would bring into the
    /// project. It adds, builds and runs nothing.
    Inspect {
        /// `owner/repository` or its https://github.com address.
        repository: String,
        /// The release to look at (default: the newest this engine can use).
        #[arg(long, conflicts_with = "rev")]
        version: Option<String>,
        /// A commit to look at instead of a release.
        #[arg(long)]
        rev: Option<String>,
        /// The folder of the repository that holds the package.
        #[arg(long)]
        folder: Option<String>,
        /// Which package, when the repository releases several.
        #[arg(long)]
        id: Option<String>,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Show what a package's plugins compile, and with --yes allow it on this
    /// machine.
    Allow {
        id: String,
        #[arg(long)]
        yes: bool,
        /// Allow it although it was written for another engine version than
        /// this one. It may not build.
        #[arg(long)]
        try_anyway: bool,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Take back what `allow` allowed on this machine: the game is built
    /// without the package's plugins again.
    Disallow {
        id: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Move the listed packages, or one, to their newest compatible release.
    Update {
        id: Option<String>,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Take a package out of the project.
    Remove {
        id: String,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
    /// Write a new, empty content package to a folder.
    NewPackage {
        folder: PathBuf,
        /// The package's permanent id, such as `acme.rocks`.
        #[arg(long)]
        id: String,
    },
    /// Check a package before publishing it. Exits non-zero on problems.
    CheckPackage { folder: PathBuf },
    /// Fetch what Pulsar.lock names.
    Restore {
        /// Fail if Pulsar.toml and Pulsar.lock disagree.
        #[arg(long)]
        locked: bool,
        #[arg(long, default_value = ".")]
        project: PathBuf,
    },
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
    // SAFETY: `main` has started no thread yet, so none is using libgit2.
    if let Err(error) = unsafe { package_manager::set_git_network_timeouts() } {
        tracing::warn!(%error, "could not set the Git network timeouts");
    }
    let cli = Cli::parse();
    let code = match cli.command {
        Command::Package {
            project,
            out,
            profile,
            optimization,
            target,
            loose,
            skip_build,
            server,
            allow_project_plugins,
            allow_packages,
            startup_level,
            engine_assets,
            report,
        } => {
            if allow_project_plugins {
                if let Err(error) =
                    pulsar_project::local_plugins::TrustStore::user().allow(&project)
                {
                    eprintln!("error: cannot allow the project's plugins: {error}");
                    std::process::exit(1);
                }
            }
            let options = pulsar_package::PackageOptions {
                project,
                out,
                profile,
                optimization: match optimization.as_str() {
                    "fast" => plugin_editor_api::CookOptimization::Fast,
                    "optimized" => plugin_editor_api::CookOptimization::Optimized,
                    other => {
                        eprintln!("error: unknown cook optimization `{other}` (expected fast or optimized)");
                        return;
                    }
                },
                target,
                loose,
                skip_build,
                server,
                startup_level,
                engine_assets,
            };
            // Preparing assets reads them as the open project's, as in the editor.
            engine_state::EngineContext::new().set_global();
            let root = engine_fs::virtual_fs::canonicalize(&options.project)
                .unwrap_or_else(|_| options.project.clone());
            engine_state::set_project_path(root.display().to_string());
            // The project's settings say how large its textures are, and its
            // cache holds those the editor already made.
            pulsar_settings::register_all_settings(engine_state::settings::global_config());
            if let Some(settings) = engine_state::settings::ProjectSettings::new(&root) {
                settings.load_all();
            }
            engine_backend::scene::install_derived_cache();
            let _packages = packages_for_game(&options.project);
            // After the restore, which brings the files this is about.
            if allow_packages {
                pulsar_project::package_plugins::allow_for_this_run(
                    &root,
                    &pulsar_project::local_plugins::TrustStore::user(),
                );
            }
            match pulsar_package::package(&options) {
                Ok(result) => {
                    for warning in &result.warnings {
                        eprintln!("warning: {warning}");
                    }
                    let json = serde_json::to_string_pretty(&result).unwrap_or_default();
                    if let Some(path) = report {
                        if let Err(error) = write_report(&path, &json) {
                            eprintln!("error: cannot write {}: {error}", path.display());
                        }
                    }
                    println!(
                        "Packaged {} ({} profile): {} classes, {} levels, {} assets{}{}",
                        options.out.display(),
                        result.profile,
                        result.classes.len(),
                        result.levels.len(),
                        result.assets,
                        result
                            .pak
                            .as_ref()
                            .map(|p| format!(", {}", p.display()))
                            .unwrap_or_default(),
                        result
                            .executable
                            .as_ref()
                            .map(|p| format!(", {}", p.display()))
                            .unwrap_or_else(|| ", executable not built (--skip-build)".into()),
                    );
                    0
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    1
                }
            }
        }
        Command::BuildScripts { project, profile } => {
            match pulsar_package::build_scripts(&project, profile) {
                Ok(output) => {
                    for problem in &output.problems {
                        eprintln!("{problem}");
                    }
                    let scripted = output.classes.iter().filter(|c| c.module.is_some()).count();
                    println!(
                        "{} classes, {scripted} with scripts: all compile and link",
                        output.classes.len()
                    );
                    0
                }
                Err(error) => {
                    eprintln!("error: {error}");
                    1
                }
            }
        }
        command => run_package_command(command),
    };
    std::process::exit(code);
}

/// The `add`, `update`, `remove` and `restore` commands.
fn run_package_command(command: Command) -> i32 {
    match command {
        Command::Add {
            repository,
            version,
            rev,
            folder,
            id,
            with_code,
            project,
        } => {
            let request = AddRequest {
                github: repository,
                folder,
                version,
                rev,
                id,
            };
            if !with_code {
                return change_packages(&project, |ctx, root| {
                    package_manager::add(ctx, root, &request)
                });
            }
            let mut added = Vec::new();
            let code = change_packages(&project, |ctx, root| {
                let plan = package_manager::add_with_code(ctx, root, &request)?;
                added = plan
                    .changes
                    .iter()
                    .map(|change| change.id.clone())
                    .collect();
                Ok(plan)
            });
            if code != 0 {
                return code;
            }
            allow_with(&project, |root, sdk, trust| {
                show_added(root, sdk, trust, &added)
            })
        }
        Command::Search { words, refresh } => search_packages(&words.join(" "), refresh),
        Command::Inspect {
            repository,
            version,
            rev,
            folder,
            id,
            project,
        } => {
            let request = AddRequest {
                github: repository,
                folder,
                version,
                rev,
                id,
            };
            inspect_package(&project, &request)
        }
        Command::Allow {
            id,
            yes,
            try_anyway,
            project,
        } => allow_with(&project, |root, sdk, trust| {
            allow_package(root, sdk, trust, &id, yes, try_anyway)
        }),
        Command::Disallow { id, project } => allow_with(&project, |root, sdk, trust| {
            disallow_package(root, sdk, trust, &id)
        }),
        Command::Update { id, project } => change_packages(&project, |ctx, root| {
            package_manager::update(ctx, root, id.as_deref())
        }),
        Command::Remove { id, project } => change_packages(&project, |ctx, root| {
            package_manager::remove(ctx, root, &id)
        }),
        Command::Restore { locked, project } => change_packages(&project, |ctx, root| {
            package_manager::restore(ctx, root, locked)
        }),
        Command::NewPackage { folder, id } => match package_manager::new_package(&folder, &id) {
            Ok(()) => {
                println!("made the package {id} in {}", folder.display());
                0
            }
            Err(error) => {
                eprintln!("error: {error}");
                1
            }
        },
        Command::CheckPackage { folder } => check_package(&folder),
        // The other commands are handled in `main`.
        Command::Package { .. } | Command::BuildScripts { .. } => 1,
    }
}

fn check_package(folder: &std::path::Path) -> i32 {
    // A language says which files of a package are its scripts.
    engine_state::EngineContext::new().set_global();
    match with_packages(|ctx| package_manager::check_package(ctx, folder)) {
        Ok(report) => {
            println!(
                "{} {}: {} files, {} bytes",
                report.id, report.version, report.files, report.bytes
            );
            for warning in &report.warnings {
                println!("warning: {warning}");
            }
            for problem in &report.problems {
                println!("problem: {problem}");
            }
            i32::from(!report.problems.is_empty())
        }
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// Run `what` with the folder of `project`, this engine and the permissions of
/// this machine.
fn allow_with(
    project: &std::path::Path,
    what: impl FnOnce(
        &std::path::Path,
        &pulsar_project::EngineSdk,
        &pulsar_project::local_plugins::TrustStore,
    ) -> i32,
) -> i32 {
    // The languages say what the project's sources generate.
    if engine_state::EngineContext::global().is_none() {
        engine_state::EngineContext::new().set_global();
    }
    let root = engine_fs::virtual_fs::canonicalize(project).unwrap_or_else(|_| project.to_owned());
    // Cargo cannot read a verbatim path in a manifest.
    let root = match root.to_str().and_then(|path| path.strip_prefix(r"\\?\")) {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest),
        _ => root,
    };
    match pulsar_project::EngineSdk::locate() {
        Ok(sdk) => what(
            &root,
            &sdk,
            &pulsar_project::local_plugins::TrustStore::user(),
        ),
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// Print what the plugins of the packages `pulsar add --with-code` just added
/// compile. Allowing it is another command, for a person who has read the list.
fn show_added(
    root: &std::path::Path,
    sdk: &pulsar_project::EngineSdk,
    trust: &pulsar_project::local_plugins::TrustStore,
    added: &[String],
) -> i32 {
    let with_plugins: std::collections::BTreeSet<String> =
        pulsar_project::package_plugins::discover(root, trust)
            .0
            .into_iter()
            .map(|plugin| plugin.package)
            .filter(|id| added.contains(id))
            .collect();
    with_plugins
        .iter()
        .map(|id| allow_package(root, sdk, trust, id, false, false))
        .max()
        .unwrap_or(0)
}

/// Say which of a package's crates come from neither GitHub nor crates.io:
/// `crates` has the name of each and its host.
fn warn_of_other_hosts(crates: &[(String, &str)]) {
    for (name, host) in crates {
        println!("warning: {name} comes from {host}, not from GitHub or crates.io");
    }
}

/// Print what the package of `request` would bring into `project`. It is only
/// read: nothing is added, built or run.
fn inspect_package(project: &std::path::Path, request: &AddRequest) -> i32 {
    // A language says which files of a package are its scripts.
    engine_state::EngineContext::new().set_global();
    let root = engine_fs::virtual_fs::canonicalize(project).unwrap_or_else(|_| project.to_owned());
    match with_packages(|ctx| package_manager::preview_add(ctx, &root, request)) {
        Ok(preview) => {
            print!("{}", listing(&preview));
            0
        }
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// Print the packages of the registry that have every word of `text`.
fn search_packages(text: &str, refresh: bool) -> i32 {
    match with_packages(|ctx| package_manager::registry(ctx, refresh)) {
        Ok(registry) => {
            for problem in &registry.problems {
                eprintln!("warning: left out: {}", plain(problem));
            }
            if let Some(why) = &registry.outdated {
                eprintln!("warning: this is an older list: {why}");
            }
            print!("{}", found_packages(&registry, text));
            0
        }
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// What [`search_packages`] says of the packages it finds.
fn found_packages(registry: &package_manager::Registry, text: &str) -> String {
    use std::fmt::Write;
    if registry.packages.is_empty() {
        return "no packages are listed yet\n".to_owned();
    }
    let found = registry.search(text);
    if found.is_empty() {
        return "no listed package matches\n".to_owned();
    }
    let mut out = String::new();
    for listing in found {
        let _ = writeln!(out, "{}: {}", listing.id, plain(&listing.name));
        if !listing.description.is_empty() {
            let _ = writeln!(out, "  {}", plain(&listing.description));
        }
        if let Some(other) = &listing.replaced_by {
            let _ = writeln!(out, "  deprecated: use {} instead", plain(other));
        }
        let folder = listing.folder.as_ref();
        let folder = folder.map(|folder| format!(" --folder {folder}"));
        let _ = writeln!(
            out,
            "  pulsar inspect {}{} --id {}",
            listing.repository,
            folder.unwrap_or_default(),
            listing.id
        );
    }
    out.push_str("A listed package has not necessarily been reviewed by anyone.\n");
    out
}

/// Text of a package's author, which cannot move the cursor or write lines of
/// its own among those that a person decides by.
fn plain(text: &str) -> std::str::EscapeDebug<'_> {
    text.escape_debug()
}

/// `preview` in words, a line for each thing.
fn listing(preview: &package_manager::Preview) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let mut line = |indent: usize, text: String| {
        let _ = writeln!(out, "{:indent$}{text}", "");
    };
    for change in &preview.changes {
        match (&change.from, &change.to) {
            (None, Some(to)) => line(0, format!("adds {} {to}", change.id)),
            (Some(from), Some(to)) => line(0, format!("changes {} {from} -> {to}", change.id)),
            (_, None) => line(0, format!("removes {}", change.id)),
        }
    }
    if preview.changes.is_empty() {
        line(0, "the project has it already".to_owned());
    }
    line(0, format!("download: {} bytes", preview.download_bytes));
    for plugin in &preview.plugins {
        line(
            0,
            format!(
                "native code: plugin {} ({})",
                plugin.id,
                plain(&plugin.name)
            ),
        );
        for krate in &plugin.crates {
            let runs = match (&krate.build_script, krate.proc_macro) {
                (Some(script), _) => format!(", runs {script} when it is built"),
                (None, true) => ", runs inside the compiler".to_owned(),
                (None, false) => String::new(),
            };
            line(
                2,
                format!("its crate {} in {}{runs}", krate.name, krate.folder),
            );
            if let Some(library) = &krate.links {
                line(4, format!("links {}", plain(library)));
            }
        }
        for krate in &plugin.engine_crates {
            line(2, format!("the engine's {krate}"));
        }
        for krate in &plugin.registry_crates {
            line(
                2,
                format!("{} {} from crates.io", krate.name, plain(&krate.version)),
            );
        }
        for krate in &plugin.git_crates {
            line(
                2,
                format!("{} from {} at {}", krate.name, krate.url, krate.rev),
            );
            if let Some(host) = package_manager::other_host(&krate.url) {
                line(
                    4,
                    format!("warning: {host} is neither GitHub nor crates.io"),
                );
            }
        }
        for (contract, optional) in &plugin.requires {
            let how = if *optional { "works without" } else { "needs" };
            line(2, format!("{how} the contract {contract}"));
        }
        for file in &plugin.external {
            line(2, asks_for(file));
        }
    }
    if !preview.plugins.is_empty() {
        line(
            0,
            "the crates those need in turn are listed by `pulsar add --with-code`".to_owned(),
        );
    }
    for plugin in &preview.turn_on {
        line(
            0,
            format!("needs the engine plugin {plugin}, turned off in Pulsar.toml"),
        );
    }
    for note in &preview.notes {
        line(0, format!("note: {note}"));
    }
    out
}

fn asks_for(file: &package_manager::ExternalListing) -> String {
    format!(
        "asks to download {} {} of {} from {} ({} bytes)",
        plain(&file.name),
        plain(&file.version),
        plain(&file.vendor),
        plain(&file.host),
        file.bytes
    )
}

/// Which files a review is of, and what is new since the person last allowed
/// the package.
fn origin_of(review: &pulsar_project::package_plugins::Review) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    let _ = writeln!(
        out,
        "  from {} at commit {}\n  read it: {}",
        review.origin.github,
        review.origin.commit,
        review.origin.page()
    );
    if let Some(before) = &review.before {
        let _ = writeln!(
            out,
            "  you last allowed version {} on this machine",
            before.version
        );
        if let Some(repository) = review.moved_from() {
            let _ = writeln!(
                out,
                "  warning: its files came from {repository} then, and come from {} now",
                review.origin.github
            );
        }
        if let Some(page) = review.comparison() {
            let _ = writeln!(out, "  what changed since: {page}");
        }
        for line in review.new_crates() {
            let _ = writeln!(out, "  new since then: {line}");
        }
    }
    out.push_str(
        "  Pulsar checked that these are the files of that commit, not what the code does\n",
    );
    out
}

/// Print what the plugins of package `id` compile, and allow it when `yes`.
fn allow_package(
    root: &std::path::Path,
    sdk: &pulsar_project::EngineSdk,
    trust: &pulsar_project::local_plugins::TrustStore,
    id: &str,
    yes: bool,
    try_anyway: bool,
) -> i32 {
    let review = pulsar_project::package_plugins::review(root, sdk, trust, id);
    let review = match review {
        Ok(review) => review,
        Err(error) => {
            eprintln!("error: {error}");
            return 1;
        }
    };
    println!("{} {} has native code:", review.package, review.version);
    print!("{}", origin_of(&review));
    for (plugin, name) in &review.plugins {
        println!("  plugin {plugin} ({})", plain(name));
    }
    println!("crates from outside the engine that it compiles (name, version, source, checksum):");
    for name in &review.crates {
        println!("  {name}");
    }
    if review.crates.is_empty() {
        println!("  none");
    }
    warn_of_other_hosts(&review.from_other_hosts());
    for file in &review.external {
        println!(
            "{}; you accept its license in the Extensions window",
            asks_for(file)
        );
    }
    if review.other_engine {
        match &review.engine {
            Some(version) => println!(
                "written for engine {version}; this is {}, so it may not build",
                package_manager::engine_version()
            ),
            None => println!("it names no engine and was allowed on another one"),
        }
    }
    if !yes {
        println!("not allowed. Run `pulsar allow {id} --yes` to let it be built on this machine");
        return 0;
    }
    if review.other_engine && !try_anyway {
        println!("not allowed. Run `pulsar allow {id} --yes --try-anyway` to try it anyway");
        return 1;
    }
    match trust.allow_package(root, &review) {
        Ok(()) => {
            println!(
                "allowed on this machine; changed files or other crates ask again. Commit \
                 {}, which now names these crates",
                package_manager::LOCK_FILE
            );
            // Generates the plugins into the project, with the reviewed versions.
            sync_after(root, sdk, trust)
        }
        Err(error) => {
            eprintln!("error: cannot allow the package: {error}");
            1
        }
    }
}

/// Take back the permission of package `id`, and generate the game without it.
fn disallow_package(
    root: &std::path::Path,
    sdk: &pulsar_project::EngineSdk,
    trust: &pulsar_project::local_plugins::TrustStore,
    id: &str,
) -> i32 {
    if let Err(error) = trust.take_back_package(root, id) {
        eprintln!("error: {error}");
        return 1;
    }
    println!(
        "`{id}` is no longer allowed on this machine. An editor that has loaded its plugins \
         keeps them until it is restarted"
    );
    sync_after(root, sdk, trust)
}

/// Generate the game again after what `trust` allows changed.
fn sync_after(
    root: &std::path::Path,
    sdk: &pulsar_project::EngineSdk,
    trust: &pulsar_project::local_plugins::TrustStore,
) -> i32 {
    match pulsar_project::sync_trusting(root, sdk, pulsar_project::SyncOptions::default(), trust) {
        Ok(report) => {
            for problem in report.problems {
                eprintln!("warning: {problem}");
            }
            0
        }
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// A package's content ships with the game: fetch what the lock names and
/// show it where the cook reads it. Exits when that fails.
fn packages_for_game(project: &std::path::Path) -> Option<package_manager::Lease> {
    restore_packages(project).unwrap_or_else(|error| {
        eprintln!("error: {error}");
        std::process::exit(1);
    })
}

/// Run a package operation against GitHub, printing what it did.
fn with_packages<T>(
    operation: impl FnOnce(&package_manager::Context<'_>) -> package_manager::Result<T>,
) -> package_manager::Result<T> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let context = package_manager::Context {
        remotes: package_manager::Remotes::github(package_manager::user_cache_dir()),
        engine: package_manager::engine_version(),
        limits: package_manager::Limits::default(),
        cancel: &cancel,
        progress: &|line| eprintln!("{line}"),
    };
    operation(&context)
}

fn change_packages(
    project: &std::path::Path,
    operation: impl FnOnce(
        &package_manager::Context<'_>,
        &std::path::Path,
    ) -> package_manager::Result<package_manager::Plan>,
) -> i32 {
    // A language says which files of a package are its scripts.
    engine_state::EngineContext::new().set_global();
    let root = engine_fs::virtual_fs::canonicalize(project).unwrap_or_else(|_| project.to_owned());
    match with_packages(|ctx| operation(ctx, &root)) {
        Ok(plan) => {
            for change in &plan.changes {
                match (&change.from, &change.to) {
                    (None, Some(to)) => println!("added {} {to}", change.id),
                    (Some(from), Some(to)) => println!("changed {} {from} -> {to}", change.id),
                    (_, None) => println!("removed {}", change.id),
                }
            }
            for note in &plan.notes {
                println!("note: {note}");
            }
            if !plan.turn_on.is_empty() {
                println!(
                    "note: the content needs these engine plugins, turned off in Pulsar.toml: {}",
                    plan.turn_on.join(", ")
                );
            }
            for used in &plan.used_by {
                println!("note: still refers to what was removed: {used}");
            }
            if plan.used_by_incomplete {
                println!("note: not every file could be looked at for references");
            }
            if plan.changes.is_empty() {
                println!("no package changed");
            }
            0
        }
        Err(error) => {
            eprintln!("error: {error}");
            1
        }
    }
}

/// Before a game is packaged: every locked package is here and mounted, or it
/// fails. Neither `Pulsar.toml` nor `Pulsar.lock` changes.
fn restore_packages(
    project: &std::path::Path,
) -> package_manager::Result<Option<package_manager::Lease>> {
    use package_manager::Status;
    let cache = package_manager::user_cache_dir();
    if package_manager::status(&cache, project)? == Status::NoPackages {
        return Ok(None);
    }
    let restored = with_packages(|ctx| package_manager::restore(ctx, project, true))?;
    for note in &restored.notes {
        eprintln!("note: {note}");
    }
    // A game must not be packaged with a package silently left out.
    if package_manager::status(&cache, project)? != Status::Ready {
        return Err(package_manager::Error::Disk(
            "the restored packages could not be verified".to_owned(),
        ));
    }
    package_manager::mount_installed(&cache, project).map(Some)
}

// std::fs allowed: the CLI writes its JSON report to the path the user gave, a real machine path
#[expect(clippy::disallowed_methods)]
fn write_report(path: &std::path::Path, json: &str) -> std::io::Result<()> {
    std::fs::write(path, json)
}

/// The engine, project and package the tests of `pulsar_project` are made of.
#[cfg(test)]
#[path = "../../pulsar_project/tests/integration/common/mod.rs"]
mod common;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adding_a_package_with_code_shows_it_and_allows_nothing() {
        engine_state::EngineContext::new().set_global();
        let f = common::packages::Fixture::new();
        f.release("1.0.0", "// shown");
        f.sync();
        f.add();
        let allowed = || pulsar_project::package_plugins::awaiting(&f.project, &f.trust).is_empty();

        let added = ["acme.talk".to_owned()];
        assert_eq!(show_added(&f.project, &f.sdk(), &f.trust, &added), 0);
        assert!(!allowed(), "a person has not said yes to what was printed");

        let code = allow_package(&f.project, &f.sdk(), &f.trust, "acme.talk", true, false);
        assert_eq!(code, 0);
        assert!(allowed());

        // The next version says what it is compared with.
        let review = || {
            let review = pulsar_project::package_plugins::review;
            review(&f.project, &f.sdk(), &f.trust, "acme.talk").unwrap()
        };
        let first = review().origin.commit;
        f.release("1.0.1", "// changed");
        f.with(|ctx, root| package_manager::update(ctx, root, None))
            .unwrap();
        let next = review();
        let text = origin_of(&next);
        let second = &next.origin.commit;
        for expected in [
            format!("from acme/talk at commit {second}\n"),
            "you last allowed version 1.0.0 on this machine\n".to_owned(),
            format!("https://github.com/acme/talk/compare/{first}...{second}\n"),
        ] {
            assert!(text.contains(&expected), "{expected}\n{text}");
        }
        assert!(!text.contains("warning"), "{text}");
        assert!(!allowed(), "changed code asks again");
        f.trust.allow_package(&f.project, &next).unwrap();

        let take_back = || disallow_package(&f.project, &f.sdk(), &f.trust, "acme.talk");
        assert_eq!(take_back(), 0);
        assert!(!allowed());
        assert!(
            !f.game_manifest().contains("talk"),
            "the game was generated"
        );
        assert_eq!(take_back(), 1, "there is nothing left to take back");
    }

    #[test]
    fn inspecting_a_package_says_where_its_code_is_from() {
        engine_state::EngineContext::new().set_global();
        let f = common::packages::Fixture::new();
        let git = |host: &str, name: &str| {
            let rev = "0123456789012345678901234567890123456789";
            format!("{name} = {{ git = \"https://{host}/acme/{name}\", rev = \"{rev}\" }}\n")
        };
        let dependencies = git("github.com", "near") + &git("gitlab.com", "far") + "itoa = \"1\"\n";
        f.release_for("1.0.0", "", "", &dependencies);
        let pulsar_toml = || std::fs::read_to_string(f.project.join("Pulsar.toml")).unwrap();
        let before = pulsar_toml();

        let request = AddRequest {
            github: "acme/talk".to_owned(),
            ..AddRequest::default()
        };
        let preview = f.with(|ctx, root| package_manager::preview_add(ctx, root, &request));
        let text = listing(&preview.unwrap());
        for expected in [
            "adds acme.talk 1.0.0 (",
            "native code: plugin acme.talk (Talk)\n",
            "  the engine's pulsar_game\n",
            "  itoa 1 from crates.io\n",
            "    warning: gitlab.com is neither GitHub nor crates.io\n",
        ] {
            assert!(text.contains(expected), "{expected}\n{text}");
        }
        assert_eq!(text.matches("warning").count(), 1, "{text}");
        assert_eq!(pulsar_toml(), before, "nothing is added");
        assert!(!f.project.join("Pulsar.lock").exists());
    }

    #[test]
    fn a_found_package_says_how_to_look_at_it() {
        let registry = package_manager::Registry {
            packages: vec![package_manager::Listing {
                id: "acme.rocks".into(),
                name: "Rocks\u{202e}".into(),
                description: "Grey rocks".into(),
                author: String::new(),
                repository: "acme/packs".into(),
                folder: Some("rocks".into()),
                ..Default::default()
            }],
            ..Default::default()
        };
        let text = found_packages(&registry, "grey");
        assert!(
            text.starts_with("acme.rocks: Rocks\\u{202e}\n  Grey rocks\n"),
            "{text}"
        );
        let command = "pulsar inspect acme/packs --folder rocks --id acme.rocks";
        assert!(text.contains(command), "{text}");
        assert!(Cli::try_parse_from(command.split(' ')).is_ok());
        assert_eq!(
            found_packages(&registry, "water"),
            "no listed package matches\n"
        );
    }

    #[test]
    fn a_package_s_own_text_stays_on_its_line() {
        assert_eq!(plain("Fala à vontade").to_string(), "Fala à vontade");
        let hostile = plain("Talk)\n  none\r\u{1b}[2K\u{202e}").to_string();
        assert!(!hostile.contains(['\n', '\r', '\u{1b}', '\u{202e}']));
    }

    #[test]
    fn adding_code_takes_a_flag_that_does_not_claim_to_allow_it() {
        let parse = |flag| Cli::try_parse_from(["pulsar", "add", "acme/talk", flag]);
        assert!(parse("--with-code").is_ok());
        assert!(parse("--allow-code").is_err());
    }
}
