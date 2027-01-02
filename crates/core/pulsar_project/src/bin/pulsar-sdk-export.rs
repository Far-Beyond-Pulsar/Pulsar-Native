//! `pulsar-sdk-export <destination> [<commit>]`: export the engine SDK of the checkout
//! this runs in (or of `PULSAR_SDK`) to `destination`, which an install ships
//! as its `sdk/` folder. The commit is the checkout's, which the crash reports of
//! games built with this SDK name. The release packaging runs it
//! (`scripts/package-release.sh`).

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line tool: what it prints is its interface"
)]

use std::path::PathBuf;
use std::process::ExitCode;

use pulsar_project::EngineSdk;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let (Some(destination), commit, None) = (args.next(), args.next(), args.next()) else {
        eprintln!("usage: pulsar-sdk-export <destination> [<commit>]");
        return ExitCode::from(2);
    };
    let destination = PathBuf::from(destination);
    match EngineSdk::locate().and_then(|sdk| sdk.export(&destination, commit.as_deref())) {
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
