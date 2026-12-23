//! TEST ONLY, NEVER COMMIT TO MAIN: the game of the streaming check.
//!
//! `streaming_check pack <project> <out>` packages a project's content (no
//! executable); `streaming_check [game options]` is a standalone game with
//! every installed plugin, reading the content key of the project named by
//! `STREAMING_CHECK_PROJECT` when it runs packaged content.

use installed_plugins as _;

fn main() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_ansi(false)
        .with_writer(std::io::stderr)
        .init();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|arg| arg == "pack") {
        let mut options = pulsar_package::PackageOptions::new(&args[2], &args[3]);
        options.skip_build = true;
        match pulsar_package::package(&options) {
            Ok(report) => tracing::info!(
                levels = ?report.levels,
                assets = report.assets,
                startup = ?report.startup_level,
                warnings = ?report.warnings,
                "CHECK packaged"
            ),
            Err(error) => {
                tracing::error!("CHECK not packaged: {error}");
                std::process::exit(1);
            }
        }
        return;
    }
    if let Some(project) = std::env::var_os("STREAMING_CHECK_PROJECT") {
        let key = pulsar_content::ContentKey::load_or_create(std::path::Path::new(&project))
            .expect("the project's content key");
        pulsar_game::standalone::install_content_key(key);
    }
    std::process::exit(pulsar_game::standalone::run(|game| {
        game.enable_project_scripting().map(|_| ())
    }));
}
