//! `pulsar`: the Pulsar command-line tool.
//!
//! ```text
//! pulsar package --project <dir> --out <dir> [--profile dev|shipping] [--target <triple>]
//!                [--loose] [--skip-build] [--startup-level <path>] [--report <file>]
//!                [--allow-project-plugins]
//! pulsar build-scripts --project <dir> [--profile dev|shipping]
//! ```

use std::path::PathBuf;

use clap::{Parser, Subcommand};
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
}

fn main() {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .init();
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
    };
    std::process::exit(code);
}

// std::fs allowed: the CLI writes its JSON report to the path the user gave, a real machine path
#[allow(clippy::disallowed_methods)]
fn write_report(path: &std::path::Path, json: &str) -> std::io::Result<()> {
    std::fs::write(path, json)
}
