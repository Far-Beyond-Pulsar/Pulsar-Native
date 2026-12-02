//! A test process: a headless app that loads the libraries it is given the way
//! the editor does, and prints an [`Outcome`] for each.

use std::io::Write as _;
use std::path::{Path, PathBuf};

use plugin_manager::{PluginManager, PluginManagerError};

use crate::registrations;
use crate::report::{Outcome, Status};

pub const FLAG: &str = "--load-in-this-process";
/// After [`FLAG`]: leave the registries to be built on first use.
pub const LAZY_FLAG: &str = "--lazy-registries";

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    // Flushed per line: the next load may take the process down.
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn file_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Runs the check's own registry reads without their diagnostics, which are
/// not a library's: building a registry reports what is wrong inside it (the
/// conversion registry two of reflection's own conversions), and a logged error
/// fails the library being tested. The check reports through its [`Report`]
/// instead; whatever the loader logs while it loads still counts.
///
/// [`Report`]: registrations::Report
fn quietly<R>(read: impl FnOnce() -> R) -> R {
    tracing::subscriber::with_default(tracing::subscriber::NoSubscriber::default(), read)
}

/// Loads `libraries` (one, or all of an install) and exits the process.
pub fn run(libraries: Vec<PathBuf>, lazy_registries: bool) -> ! {
    // Warnings and errors go to stderr, which the parent reads.
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    // What each library is attached to.
    engine_state::context::EngineContext::new().set_global();
    // The settings database each library is handed, set up as the editor does.
    pulsar_settings::register_all_settings(engine_state::settings::global_config());

    gpui::Application::headless().run(move |cx| {
        ui::init(cx);
        let mut manager = PluginManager::new();
        // What the lists hold before any library adds to them.
        let before = registrations::snapshot();
        if !lazy_registries {
            quietly(registrations::build_registries);
        }
        let mut prepared = Vec::new();
        for path in &libraries {
            // Said before the load, so a crash names its library.
            say(&format!("loading {}", file_of(path)));
            prepared.push((path.clone(), PluginManager::prepare_plugin(path)));
        }
        for (path, result) in PluginManager::order_prepared_plugins(prepared) {
            let file = file_of(&path);
            say(&format!("installing {file}"));
            let outcome =
                match result.and_then(|prepared| manager.install_prepared_plugin(prepared, cx)) {
                    Ok(id) => Outcome::new(file, Status::Loaded, id.to_string()),
                    Err(error @ PluginManagerError::DependencyUnmet { .. }) => {
                        Outcome::new(file, Status::NeedsDependency, error.to_string())
                    }
                    Err(error @ PluginManagerError::AlreadyLinked { .. }) => {
                        Outcome::new(file, Status::Linked, error.to_string())
                    }
                    Err(error) => Outcome::new(file, Status::Failed, error.to_string()),
                };
            say(&outcome.line());
        }
        say(&quietly(|| registrations::check(&before)).line());
        // Libraries are never unloaded, and their threads need no shutdown here.
        std::process::exit(0);
    });
    // `run` returns only if the app could not start.
    eprintln!("ERROR the headless app did not run");
    std::process::exit(3);
}
