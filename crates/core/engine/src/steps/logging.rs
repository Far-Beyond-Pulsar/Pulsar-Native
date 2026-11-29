//! Logging step: Tracy/tracing setup.

use crate::consts;
use crate::init::{InitContext, InitError};

pub fn run(ctx: &mut InitContext) -> Result<(), InitError> {
    let log_guard = crate::logging::init(ctx.launch_args.verbose);

    tracing::debug!("{}", consts::ENGINE_NAME);
    tracing::debug!("Version: {}", consts::ENGINE_VERSION);
    tracing::debug!("Authors: {}", consts::ENGINE_AUTHORS);
    tracing::debug!("Description: {}", consts::ENGINE_DESCRIPTION);
    tracing::debug!("🚀 Starting Pulsar Engine with Winit + GPUI Zero-Copy Composition");
    tracing::debug!(
        "Command-line arguments: {:?}",
        std::env::args().collect::<Vec<_>>()
    );

    ctx.log_guard = Some(log_guard);
    report_native_modules();
    Ok(())
}

/// Logs each native module's implementation library when it is loaded, and
/// those already loaded now. A library loads on the first call into its API, so
/// a module with no "loaded" line has not been used.
fn report_native_modules() {
    // Every native module's API, by the implementation library behind it.
    let mut watched = vec!["profiling_impl"];
    profiling::boundary::on_load(log_native_module);
    #[cfg(feature = "shared-dylibs")]
    {
        watched.push("scenedb_impl");
        scenedb_api::boundary::on_load(log_native_module);
    }
    tracing::info!(
        target: "native_modules",
        "Native modules watched: {}. Each logs a 'Native module loaded' line when first used.",
        watched.join(", ")
    );
}

fn log_native_module(library: &profiling::boundary::LoadedLibrary) {
    tracing::info!(
        target: "native_modules",
        "Native module loaded: {} from {} in {:.1} ms",
        library.name,
        library.path.display(),
        library.took.as_secs_f64() * 1000.0
    );
}
