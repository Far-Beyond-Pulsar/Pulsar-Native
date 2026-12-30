//! `pulsar-sdk-export <destination>`: export the engine SDK of the checkout
//! this runs in (or of `PULSAR_SDK`) to `destination`, which an install ships
//! as its `sdk/` folder. The release packaging runs it
//! (`scripts/package-release.sh`).

use std::path::PathBuf;
use std::process::ExitCode;

use pulsar_project::EngineSdk;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(destination), None) = (args.next(), args.next()) else {
        eprintln!("usage: pulsar-sdk-export <destination>");
        return ExitCode::from(2);
    };
    match EngineSdk::locate().and_then(|sdk| sdk.export(&destination)) {
        Ok(index) => {
            println!(
                "exported {} engine packages to {}",
                index.packages.len(),
                destination.display()
            );
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
