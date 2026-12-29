//! Throwaway (packages-grids).
//! packages_grids add <cache> <repositories> <project> <owner/name>
//! packages_grids sync <engine checkout> <project>
use std::path::Path;
use std::sync::atomic::AtomicBool;

use package_manager::{add_with_code, engine_version, AddRequest, Context, Limits, Remotes};
use pulsar_project::local_plugins::TrustStore;
use pulsar_project::{package_plugins, sync_trusting, EngineSdk, SyncOptions};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args[0] == "sync" {
        let (trust, project) = (TrustStore::user(), Path::new(&args[2]));
        println!("permissions in {}", trust.permissions_file().display());
        let sdk = EngineSdk::at(Path::new(&args[1])).expect("the engine checkout");
        let report = sync_trusting(project, &sdk, SyncOptions::default(), &trust).expect("sync");
        println!("changed {}", report.changed());
        println!("problems {:#?}", report.problems);
        println!("not allowed {:?}", report.packages_not_allowed);
        println!("awaiting {:?}", package_plugins::awaiting(project, &trust));
        println!("unchecked {:?}", package_plugins::unchecked(project, &trust));
        return;
    }
    let cancel = AtomicBool::new(false);
    let ctx = Context {
        remotes: Remotes::folder(&args[1], &args[2]),
        engine: engine_version(),
        limits: Limits::default(),
        cancel: &cancel,
        progress: &|line| println!("{line}"),
    };
    let request = AddRequest { github: args[4].clone(), ..AddRequest::default() };
    match add_with_code(&ctx, Path::new(&args[3]), &request) {
        Ok(_) => println!("added {}", args[4]),
        Err(error) => { eprintln!("error: {error}"); std::process::exit(1) }
    }
}
