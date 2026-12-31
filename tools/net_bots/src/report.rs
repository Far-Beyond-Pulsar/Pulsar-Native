//! What a case came to, as a line, a table and JSON.

use serde::{Deserialize, Serialize};
use std::fmt::Write as _;
use std::path::Path;

use crate::directed::Directed;
use crate::scenario::Scenario;
use crate::{players, server, zones, Result};

#[derive(Debug, Serialize, Deserialize)]
pub struct CaseReport {
    pub scenario: Scenario,
    /// Players who got in at the start, and how long until the last one was.
    pub joined: usize,
    pub join_ms: f64,
    /// The server the players are connected to.
    pub served: server::Measured,
    /// The servers behind it, if the world is in zones.
    pub zones: Vec<zones::Measured>,
    /// Objects that no zone had at the end, or more than one.
    pub lost_or_doubled: usize,
    /// What became of the zones, with a director.
    pub directed: Option<Directed>,
    pub played: players::Measured,
    pub compared: players::Compared,
}

impl CaseReport {
    /// Whether everyone joined, stayed and ended with the server's objects.
    pub fn right(&self) -> bool {
        let end = &self.compared;
        self.joined == self.scenario.bots
            && end.compared > 0
            && self.lost_or_doubled == 0
            && end.missing + end.misplaced + end.extra + end.lost + end.unanswered + end.absent == 0
    }

    fn sends_per_s(&self) -> f64 {
        f64::from(self.served.sends) / self.served.seconds
    }

    /// Kilobytes a second to one player, as sent: sealed, without IP headers.
    fn kb_per_s(&self) -> f64 {
        let players = self.served.players.max(1) as f64;
        self.served.sent_bytes as f64 / 1e3 / self.served.seconds / players
    }

    /// The least or most of `of` over the players' connections; 0 with none.
    fn over_clients(&self, pick: fn(f64, f64) -> f64, of: fn(&server::Client) -> f64) -> f64 {
        let all = self.served.clients.iter().map(of);
        all.reduce(pick).unwrap_or(0.0)
    }

    /// How far behind the newest send objects are, in milliseconds.
    fn behind_ms(&self, sends: f64) -> f64 {
        sends / self.sends_per_s().max(0.001) * 1e3
    }

    pub fn summary(&self) -> String {
        let end = &self.compared;
        format!(
            "  tick {:.1} ms (99%: {:.1}), send {:.1} ms (99%: {:.1}), {:.1} sends/s, {:.1} kB/s a player, {:.0} MB; \
             at the end {} missing, {} misplaced, {} extra of {}; {} connections lost, \
             {} joins unanswered, deepest queue {:.1} kB",
            self.served.tick_p50,
            self.served.tick_p99,
            self.served.send_p50,
            self.served.send_p99,
            self.sends_per_s(),
            self.kb_per_s(),
            self.served.memory,
            end.missing,
            end.misplaced,
            end.extra,
            end.compared,
            end.lost,
            end.unanswered,
            self.over_clients(f64::max, |it| it.queued_max as f64) / 1e3
        )
    }
}

type Column = (&'static str, fn(&CaseReport) -> String);

fn table(out: &mut String, cases: &[CaseReport], columns: &[Column]) {
    let names: Vec<&str> = columns.iter().map(|(name, _)| *name).collect();
    let _ = writeln!(out, "| {} |", names.join(" | "));
    let _ = writeln!(out, "|{}", "---:|".repeat(columns.len()));
    for case in cases {
        let cells: Vec<String> = columns.iter().map(|(_, cell)| cell(case)).collect();
        let _ = writeln!(out, "| {} |", cells.join(" | "));
    }
    out.push('\n');
}

const SERVER: &[Column] = &[
    ("Players", |c| c.scenario.bots.to_string()),
    ("Objects", |c| c.scenario.objects.to_string()),
    ("Tick, ms", |c| format!("{:.1}", c.served.tick_p50)),
    ("99% of ticks, ms", |c| format!("{:.1}", c.served.tick_p99)),
    ("Send, ms", |c| format!("{:.1}", c.served.send_p50)),
    ("99% of sends, ms", |c| format!("{:.1}", c.served.send_p99)),
    ("Sends per second", |c| format!("{:.1}", c.sends_per_s())),
    ("kB/s per player", |c| format!("{:.1}", c.kb_per_s())),
    ("Memory, MB", |c| format!("{:.0}", c.served.memory)),
    ("Empty, MB", |c| format!("{:.0}", c.served.memory_empty)),
    ("Cores", |c| format!("{:.2}", c.served.cores)),
];

const PARTS: &[Column] = &[
    ("Players", |c| c.scenario.bots.to_string()),
    ("Objects", |c| c.scenario.objects.to_string()),
    ("Move objects", |c| format!("{:.2}", c.served.parts.objects)),
    ("Engine", |c| format!("{:.2}", c.served.parts.engine)),
    ("Capture", |c| format!("{:.2}", c.served.parts.capture)),
    ("Receive", |c| format!("{:.2}", c.served.parts.receive)),
    ("Interest", |c| format!("{:.2}", c.served.parts.interest)),
    ("Encode", |c| format!("{:.2}", c.served.parts.encode)),
    ("State", |c| format!("{:.2}", c.served.parts.state)),
    ("Reliable", |c| format!("{:.2}", c.served.parts.reliable)),
];

/// What each player's connection had to carry.
const CONNECTIONS: &[Column] = &[
    ("Players", |c| c.scenario.bots.to_string()),
    ("Objects", |c| c.scenario.objects.to_string()),
    ("Least kB/s", |c| {
        format!("{:.1}", c.over_clients(f64::min, |it| it.kb_per_s))
    }),
    ("Most kB/s", |c| {
        format!("{:.1}", c.over_clients(f64::max, |it| it.kb_per_s))
    }),
    ("Deepest queue, kB", |c| {
        let deepest = c.over_clients(f64::max, |it| it.queued_max as f64);
        format!("{:.1}", deepest / 1e3)
    }),
    ("Waiting at the end, kB", |c| {
        let waiting = c.over_clients(f64::max, |it| it.queued_end as f64);
        format!("{:.1}", waiting / 1e3)
    }),
];

const PLAYERS: &[Column] = &[
    ("Players", |c| c.scenario.bots.to_string()),
    ("Objects", |c| c.scenario.objects.to_string()),
    ("All in after, ms", |c| format!("{:.0}", c.join_ms)),
    ("Rejoin, ms", |c| format!("{:.0}", c.played.rejoin_p50)),
    ("Objects per player", |c| format!("{:.0}", c.played.objects)),
    ("Behind, ms", |c| {
        format!("{:.0}", c.behind_ms(c.played.behind_p50))
    }),
    ("99% behind, ms", |c| {
        format!("{:.0}", c.behind_ms(c.played.behind_p99))
    }),
    ("Players late, ms", |c| format!("{:.0}", c.played.late_max)),
    ("Dropped by the system", |c| {
        let sent = c.served.sent.max(1) as f64;
        let dropped = c.served.sent.saturating_sub(c.played.arrived) as f64;
        format!("{:.1}%", dropped / sent * 100.0)
    }),
    ("Lost connections", |c| c.compared.lost.to_string()),
    ("Joins unanswered", |c| c.compared.unanswered.to_string()),
    ("Settled after, ms", |c| {
        format!("{:.0}", c.compared.settled_ms)
    }),
    ("Wrong at the end", |c| {
        let end = &c.compared;
        let wrong = end.missing + end.misplaced + end.extra;
        format!("{wrong} of {}", end.compared)
    }),
];

/// The servers behind a gateway.
fn zones(out: &mut String, cases: &[CaseReport]) {
    out.push_str(
        "The zones' servers, on the machine of the gateway and the players. The gateway is above: \
         there `Tick` is what putting the zones together for a send took.\n\n\
         | Players | Zone | Objects | Came from others | Tick, ms | 99% of ticks, ms | Memory, MB | Cores |\n\
         |---:|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    for case in cases {
        for (index, zone) in case.zones.iter().enumerate() {
            let served = &zone.served;
            let _ = writeln!(
                out,
                "| {} | {index} | {} | {} | {:.1} | {:.1} | {:.0} | {:.2} |",
                case.scenario.bots,
                zone.objects,
                zone.came,
                served.tick_p50,
                served.tick_p99,
                served.memory,
                served.cores
            );
        }
    }
    out.push('\n');
}

/// What the director did.
fn directed(out: &mut String, cases: &[CaseReport]) {
    out.push_str(
        "The zones, with a director. The server above is all gateways together, and its times \
         are the slowest one's:\n\n\
         | Players | Most zones | Zones at the end | Splits | Joins | Servers killed | \
         Directors killed | Zone without a server, ms | At most, ms | Highest load | \
         Objects lost or doubled |\n\
         |---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|\n",
    );
    for case in cases {
        let Some(it) = &case.directed else { continue };
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} | {} | {} | {:.0} | {:.0} | {:.2} | {} |",
            case.scenario.bots,
            it.most_zones,
            it.zones_at_end,
            it.splits,
            it.merges,
            it.killed,
            it.directors_killed,
            it.without_p50,
            it.without_max,
            it.load_max,
            case.lost_or_doubled
        );
    }
    out.push('\n');
}

/// The report of every case.
pub fn markdown(cases: &[CaseReport]) -> String {
    let mut out = String::from("The server:\n\n");
    table(&mut out, cases, SERVER);
    out.push_str(
        "Where the time goes, in ms. The first three are an average tick of the game, the rest is \
         the network thread's for one send:\n\n",
    );
    table(&mut out, cases, PARTS);
    if cases.iter().any(|case| !case.zones.is_empty()) {
        zones(&mut out, cases);
    }
    if cases.iter().any(|case| case.directed.is_some()) {
        directed(&mut out, cases);
    }
    out.push_str("What the players see:\n\n");
    table(&mut out, cases, PLAYERS);
    out.push_str("Each player's connection, as the server had it:\n\n");
    table(&mut out, cases, CONNECTIONS);
    out
}

pub fn write(folder: &Path, table: &str, cases: &[CaseReport]) -> Result<()> {
    use engine_fs::virtual_fs;
    virtual_fs::create_dir_all(folder)?;
    virtual_fs::write_file(&folder.join("report.md"), table.as_bytes())?;
    let json = serde_json::to_vec_pretty(cases)?;
    virtual_fs::write_file(&folder.join("report.json"), &json)?;
    Ok(())
}
