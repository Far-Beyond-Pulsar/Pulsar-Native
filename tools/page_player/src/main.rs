//! A player in a browser.
//!
//! ```text
//! page_player                              serve a world and the page to join it with
//! page_player --check                      and see to it that a browser and a desktop player see the same
//! page_player --check --loss 0.05          over links that lose datagrams
//! ```
//!
//! Compiled for the browser this program is the page's module (`page`): the
//! game itself (`TickLoop`), which joins as any game does
//! (`TickLoop::connect`), without the renderer. The page draws what it sees
//! from above. Compiled for this machine it builds the page (`build`), serves
//! it with a world in which things move (`world`), and with `--check` opens it
//! in a browser with no window, has a desktop player join too, and compares
//! what both see with what the server has (`check`).

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line tool: what it prints is its interface"
)]

#[cfg(not(target_arch = "wasm32"))]
mod build;
#[cfg(not(target_arch = "wasm32"))]
mod check;
#[cfg(target_arch = "wasm32")]
mod page;
#[cfg(not(target_arch = "wasm32"))]
mod relay;
mod seen;
#[cfg(not(target_arch = "wasm32"))]
mod web;
#[cfg(not(target_arch = "wasm32"))]
mod world;

#[cfg(target_arch = "wasm32")]
fn main() {}

#[cfg(not(target_arch = "wasm32"))]
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[cfg(not(target_arch = "wasm32"))]
#[derive(clap::Parser)]
#[command(about = "A player in a browser: serves a world and the page to join it with")]
struct Options {
    /// The UDP port players join at.
    #[arg(long, default_value_t = 7788)]
    port: u16,
    /// The TCP port the page is at.
    #[arg(long, default_value_t = 8788)]
    http: u16,
    /// Have a browser without a window join, and a desktop player, and compare
    /// what they see with what the server has. Fails when that differs.
    #[arg(long)]
    check: bool,
    /// The share of datagrams that both players' links lose, each way.
    #[arg(long, default_value_t = 0.0)]
    loss: f64,
    /// Chromium or Firefox, for `--check`; else `CHROME`, else one on `PATH`.
    #[arg(long)]
    browser: Option<std::path::PathBuf>,
    /// The page as built before, instead of building it.
    #[arg(long)]
    page: Option<std::path::PathBuf>,
}

#[cfg(not(target_arch = "wasm32"))]
fn main() -> std::process::ExitCode {
    let options = <Options as clap::Parser>::parse();
    match run(&options) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("page_player: {error}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn run(options: &Options) -> Result<()> {
    let page = match &options.page {
        Some(page) => page.clone(),
        None => build::page()?,
    };
    if options.check {
        check::run(options, &page)
    } else {
        web::serve(options, &page)
    }
}
