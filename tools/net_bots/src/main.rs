//! Load-tests a game's multiplayer server: how long its ticks take, how much
//! it sends and how much memory it holds with many players connected.
//!
//! ```text
//! net_bots                                      50, 100 and 250 players, 1,000 moving objects, 5% loss
//! net_bots --bots 100 --objects 10000           another load
//! net_bots --bots 8 --seconds 5 --check         exit 1 if a player saw something wrong or was lost
//! net_bots --npcs --bots 250 --objects 10000 --in-sight 700   the objects are NPCs that think
//! net_bots --link-kb 20                         players on slow links
//! net_bots --zones 4                            the world on four servers behind a gateway
//! net_bots --flood 50000                        fake joins each second meanwhile
//! net_bots --out <folder>                       also write report.md and report.json there
//! ```
//!
//! Each case is a server in one process (`TickLoop::host`, the server a game
//! runs, with no window or renderer) and the players in another
//! (`pulsar_game::net::Bot`), over UDP on this machine. Every player's link
//! loses and delays datagrams both ways (`pulsar_net::link_sim`).
//!
//! With `--zones`, each zone is a server in a process of its own (`zones`), and
//! the players join a gateway in another.
//!
//! What the players do is what the server can take from a player today: they
//! join, look from a place that moves, acknowledge, leave and come back. On
//! the server objects move, appear and are destroyed. Then everything stands
//! still, and each player's objects are compared with the server's.

mod children;
mod flood;
mod npcs;
mod players;
mod report;
mod scenario;
mod server;
mod zones;

use clap::{Parser, Subcommand};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use children::Child;
use report::CaseReport;
use scenario::Scenario;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// How long the players get to join before the case goes on without them.
const JOIN_DEADLINE: Duration = Duration::from_secs(40);

#[derive(Parser)]
#[command(about = "Load-tests a game's multiplayer server with headless players")]
struct Cli {
    #[command(subcommand)]
    part: Option<Part>,
    /// Players, one case each.
    #[arg(long, value_delimiter = ',', default_value = "50,100,250")]
    bots: Vec<usize>,
    #[command(flatten)]
    scenario: Scenario,
    /// Write report.md and report.json into this folder.
    #[arg(long)]
    out: Option<PathBuf>,
    /// Exit with 1 when a player was lost or ended with a wrong object.
    #[arg(long)]
    check: bool,
}

/// The processes of one case; started by the tool itself.
#[derive(Subcommand)]
enum Part {
    #[command(hide = true)]
    Server { scenario: String },
    #[command(hide = true)]
    Zone {
        scenario: String,
        folder: PathBuf,
        zone: usize,
    },
    #[command(hide = true)]
    Gateway { scenario: String, folder: PathBuf },
    #[command(hide = true)]
    Players { scenario: String, server: String },
    #[command(hide = true)]
    Flood { per_s: u32, server: String },
}

fn run_case(scenario: &Scenario) -> Result<CaseReport> {
    let description = serde_json::to_string(scenario)?;
    let mut world = match scenario.zones {
        0 => None,
        _ => Some(zones::World::start(scenario)?),
    };
    let mut server = match &world {
        Some(world) => world.gateway()?,
        None => Child::start(&["server", &description])?,
    };
    let server::Said::Listening { address } = server.hear()? else {
        return Err("the server did not say where it listens".into());
    };
    // It ends with this value.
    let _flood = match scenario.flood {
        0 => None,
        per_s => Some(Child::start(&["flood", &per_s.to_string(), &address])?),
    };
    let mut players = Child::start(&["players", &description, &address])?;
    let players::Said::Joined { joined, join_ms } = players.hear()? else {
        return Err("the players did not say who joined".into());
    };
    std::thread::sleep(Duration::from_secs_f64(scenario.warmup));

    server.tell(&server::Command::Measure)?;
    players.tell(&players::Command::Measure)?;
    if let Some(world) = &mut world {
        world.tell(&zones::Command::Measure)?;
    }
    let server::Said::Measured(served) = server.hear()? else {
        return Err("the server sent no measurements".into());
    };
    let players::Said::Measured(played) = players.hear()? else {
        return Err("the players sent no measurements".into());
    };
    let measured = world.as_mut().map(zones::World::measured).transpose()?;

    players.tell(&players::Command::Stand)?;
    let (objects, lost_or_doubled) = if let Some(world) = &mut world {
        world.settle()?
    } else {
        server.tell(&server::Command::Settle)?;
        let server::Said::Settled { objects } = server.hear()? else {
            return Err("the server did not say where its objects are".into());
        };
        (objects, 0)
    };
    players.tell(&players::Command::Compare { objects })?;
    let players::Said::Compared(compared) = players.hear()? else {
        return Err("the players did not compare".into());
    };
    Ok(CaseReport {
        scenario: scenario.clone(),
        joined,
        join_ms,
        served,
        zones: measured.unwrap_or_default(),
        lost_or_doubled,
        played,
        compared,
    })
}

fn run(cli: &Cli) -> Result<bool> {
    let mut cases = Vec::new();
    for &bots in &cli.bots {
        let scenario = Scenario {
            bots,
            ..cli.scenario.clone()
        };
        eprintln!("{scenario}");
        let case = run_case(&scenario)?;
        eprintln!("{}\n", case.summary());
        cases.push(case);
    }
    let table = report::markdown(&cases);
    println!("{table}");
    if let Some(folder) = &cli.out {
        report::write(folder, &table, &cases)?;
    }
    Ok(cases.iter().all(CaseReport::right))
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match &cli.part {
        Some(Part::Server { scenario }) => server::run(scenario).map(|()| true),
        Some(Part::Zone {
            scenario,
            folder,
            zone,
        }) => zones::run(scenario, folder, *zone).map(|()| true),
        Some(Part::Gateway { scenario, folder }) => {
            zones::run_gateway(scenario, folder).map(|()| true)
        }
        Some(Part::Players { scenario, server }) => players::run(scenario, server).map(|()| true),
        Some(Part::Flood { per_s, server }) => flood::run(*per_s, server).map(|()| true),
        None => run(&cli),
    };
    match result {
        Ok(right) if right || !cli.check => ExitCode::SUCCESS,
        Ok(_) => {
            eprintln!("A player was lost or ended with a wrong object");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("net_bots: {error}");
            ExitCode::FAILURE
        }
    }
}
