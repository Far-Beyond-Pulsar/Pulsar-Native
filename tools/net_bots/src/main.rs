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
//! net_bots --zones 2 --hotspot 80                       a crowd across a cut, unevenly
//! net_bots --servers 6 --kill-every 20 --day 240   zones that are split and joined, servers that are killed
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
//! the players join a gateway in another. With `--servers`, a director says
//! which zones there are, on programs like those a game is run with (`directed`).
//!
//! What the players do is what the server can take from a player today: they
//! join, look from a place that moves, acknowledge, leave and come back. On
//! the server objects move, appear and are destroyed. Then everything stands
//! still, and each player's objects are compared with the server's.

#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "a command line tool: what it prints is its interface"
)]

mod children;
mod directed;
mod flood;
mod npcs;
mod players;
mod report;
mod scenario;
mod server;
mod things;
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
const JOIN_DEADLINE: Duration = Duration::from_secs(120);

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
    Gateway {
        scenario: String,
        folder: PathBuf,
        number: u8,
    },
    #[command(hide = true)]
    Program {
        scenario: String,
        #[arg(last = true)]
        arguments: Vec<String>,
    },
    #[command(hide = true)]
    Players { scenario: String, server: String },
    #[command(hide = true)]
    Flood { per_s: u32, server: String },
}

/// What the players join, and what is behind it.
enum World {
    /// One server has it all.
    Whole(Child),
    Zones(Child, zones::World),
    Directed(directed::World),
}

/// Everything stands: where, and what is not as it should be.
struct Settled {
    objects: Vec<(String, [f64; 3])>,
    lost_or_doubled: usize,
    directed: Option<directed::Directed>,
}

impl World {
    fn start(scenario: &Scenario) -> Result<Self> {
        if scenario.servers > 0 {
            return Ok(Self::Directed(directed::World::start(scenario)?));
        }
        if scenario.zones > 0 {
            let world = zones::World::start(scenario)?;
            return Ok(Self::Zones(world.gateway()?, world));
        }
        let description = serde_json::to_string(scenario)?;
        Ok(Self::Whole(Child::start(&["server", &description])?))
    }

    /// The processes that the players are connected to.
    fn doors(&mut self) -> &mut [Child] {
        match self {
            Self::Whole(server) | Self::Zones(server, _) => std::slice::from_mut(server),
            Self::Directed(world) => world.gateways(),
        }
    }

    fn addresses(&mut self) -> Result<Vec<String>> {
        let hear = |door: &mut Child| match door.hear()? {
            server::Said::Listening { address } => Ok(address),
            _ => Err("the server did not say where it listens".into()),
        };
        self.doors().iter_mut().map(hear).collect()
    }

    fn measure(&mut self) -> Result<()> {
        for door in self.doors() {
            door.tell(&server::Command::Measure)?;
        }
        match self {
            Self::Whole(_) => Ok(()),
            Self::Zones(_, world) => world.tell(&zones::Command::Measure),
            Self::Directed(world) => world.trouble(),
        }
    }

    fn measured(&mut self) -> Result<(server::Measured, Vec<zones::Measured>)> {
        let mut served: Option<server::Measured> = None;
        for door in self.doors() {
            let server::Said::Measured(measured) = door.hear()? else {
                return Err("the server sent no measurements".into());
            };
            served = Some(match served {
                Some(others) => others.with(measured),
                None => measured,
            });
        }
        let zones = match self {
            Self::Zones(_, world) => world.measured()?,
            _ => Vec::new(),
        };
        Ok((served.unwrap_or_default(), zones))
    }

    fn settle(&mut self) -> Result<Settled> {
        let (objects, lost_or_doubled, directed) = match self {
            Self::Whole(server) => {
                server.tell(&server::Command::Settle)?;
                let server::Said::Settled { objects } = server.hear()? else {
                    return Err("the server did not say where its objects are".into());
                };
                (objects, 0, None)
            }
            Self::Zones(_, world) => {
                let (objects, wrong) = world.settle()?;
                (objects, wrong, None)
            }
            Self::Directed(world) => {
                let (objects, wrong, directed) = world.settle()?;
                (objects, wrong, Some(directed))
            }
        };
        Ok(Settled {
            objects,
            lost_or_doubled,
            directed,
        })
    }
}

fn run_case(scenario: &Scenario) -> Result<CaseReport> {
    let description = serde_json::to_string(scenario)?;
    let mut world = World::start(scenario)?;
    let addresses = world.addresses()?;
    // It ends with this value.
    let _flood = match scenario.flood {
        0 => None,
        per_s => Some(Child::start(&["flood", &per_s.to_string(), &addresses[0]])?),
    };
    let mut players = Child::start(&["players", &description, &addresses.join(",")])?;
    let players::Said::Joined { joined, join_ms } = players.hear()? else {
        return Err("the players did not say who joined".into());
    };
    std::thread::sleep(Duration::from_secs_f64(scenario.warmup));

    world.measure()?;
    players.tell(&players::Command::Measure)?;
    let (served, zones) = world.measured()?;
    let players::Said::Measured(played) = players.hear()? else {
        return Err("the players sent no measurements".into());
    };

    players.tell(&players::Command::Stand)?;
    let settled = world.settle()?;
    let objects = settled.objects;
    players.tell(&players::Command::Compare { objects })?;
    let players::Said::Compared(compared) = players.hear()? else {
        return Err("the players did not compare".into());
    };
    Ok(CaseReport {
        scenario: scenario.clone(),
        joined,
        join_ms,
        served,
        zones,
        lost_or_doubled: settled.lost_or_doubled,
        directed: settled.directed,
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
        for example in &case.compared.examples {
            eprintln!("  {example}");
        }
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
        Some(Part::Gateway {
            scenario,
            folder,
            number,
        }) => zones::run_gateway(scenario, folder, *number).map(|()| true),
        Some(Part::Program {
            scenario,
            arguments,
        }) => directed::run(scenario, arguments).map(|()| true),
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
