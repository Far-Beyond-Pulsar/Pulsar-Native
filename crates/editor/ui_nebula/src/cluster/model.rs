//! What the views make of a [`Snapshot`]: the rows of the tree of cells,
//! machines and lanes, the alerts and the plugins' spread over the agents.

use pulsar_nebula::proto::wire::{AgentStatus, CellStatus, RefusedPlugin};
use pulsar_nebula::proto::LaneKind;
use pulsar_nebula::Lanes;
use ui_common::chrome::Severity;

use super::watch::{LaneJob, Snapshot, Wants};

/// One row of the tree.
#[derive(Clone, Debug)]
pub enum Row {
    Cell {
        cell: CellStatus,
        open: bool,
    },
    /// An agent, as the overview lists it.
    Agent(AgentStatus),
    /// The head of this machine's lanes: how many run, and how many there are.
    Here {
        running: usize,
        lanes: Lanes,
        open: bool,
    },
    /// The head of a machine's lanes: one agent, or several [`together`].
    Machine {
        cell: String,
        agents: Vec<AgentStatus>,
        open: bool,
    },
    Lane {
        /// Which agent and lane it is, in words.
        place: String,
        /// The number on its square, or "GPU".
        tag: String,
        /// How busy what its number names is now: a core of the machine, or
        /// the graphics card. `None` when that is not told.
        load: Option<u8>,
        /// Every other lane of a machine is tinted.
        stripe: bool,
        job: Option<LaneJob>,
        /// The jobs that ended on it, oldest first.
        past: Vec<LaneJob>,
    },
    /// The times under a machine's lanes.
    Axis,
    /// The space after a machine's lanes.
    Gap,
    /// Why something is not shown.
    Note(String),
}

/// A bar narrower than this has no room for a name of its own.
const NAMED_PX: f32 = 56.0;
/// Narrow jobs this close to one another share a bar.
const JOIN_PX: f32 = 24.0;

/// What a job is part of, as the colours tell it: its build. Each crate that
/// Cargo compiles on the cluster is a build of its own, and nothing says which
/// run of Cargo asked for it, so those are one.
pub fn part_of(job: &LaneJob) -> &str {
    if job.build.starts_with("rustc ") {
        "Rust compiles"
    } else {
        &job.build
    }
}

/// The names a shared bar has room for, longest job first, and how many more
/// there are. `room` is in characters.
pub fn names(mut jobs: Vec<(&str, u64)>, room: usize) -> String {
    jobs.sort_by_key(|(_, took)| std::cmp::Reverse(*took));
    let mut said = String::new();
    for (n, (name, _)) in jobs.iter().enumerate() {
        let left = jobs.len() - n - 1;
        let more = if left > 0 {
            format!(" +{left}")
        } else {
            String::new()
        };
        let comma = if n > 0 { 2 } else { 0 };
        let wide = said.chars().count() + comma + name.chars().count() + more.len();
        if n > 0 && wide > room {
            said.push_str(&format!(" +{}", left + 1));
            return said;
        }
        if n > 0 {
            said.push_str(", ");
        }
        said.push_str(name);
    }
    said
}

/// One bar of a lane: a job, or several short ones that are too close to tell
/// apart at this zoom.
#[derive(Clone, Debug, PartialEq)]
pub struct Bar {
    /// Where its jobs are among the ones given, in order of time.
    pub jobs: std::ops::Range<usize>,
    pub start_ns: u64,
    pub end_ns: u64,
    /// The job that took longest, whose name the bar says.
    pub named: usize,
    pub failed: bool,
}

/// The bars of `jobs`, oldest first, on a track `width` pixels wide that shows
/// `shown` nanoseconds. Running jobs keep a bar of their own.
pub fn bars(jobs: &[&LaneJob], shown: u64, width: f32, now: u64) -> Vec<Bar> {
    let px_of = |ns: u64| ns as f64 / shown.max(1) as f64 * f64::from(width);
    let end_of = |job: &LaneJob| job.end_ns.unwrap_or(now).max(job.since_ns);
    let narrow = |job: &LaneJob| {
        job.end_ns.is_some() && px_of(end_of(job) - job.since_ns) < f64::from(NAMED_PX)
    };
    let mut out: Vec<Bar> = Vec::new();
    for (at, job) in jobs.iter().enumerate() {
        let (start, end) = (job.since_ns, end_of(job));
        if let Some(last) = out.last_mut() {
            let gap = px_of(start.saturating_sub(last.end_ns));
            if narrow(job) && narrow(jobs[last.jobs.end - 1]) && gap <= f64::from(JOIN_PX) {
                last.jobs.end = at + 1;
                last.end_ns = last.end_ns.max(end);
                last.failed |= job.failed;
                let longest = jobs[last.named];
                if end - start > end_of(longest) - longest.since_ns {
                    last.named = at;
                }
                continue;
            }
        }
        out.push(Bar {
            jobs: at..at + 1,
            start_ns: start,
            end_ns: end,
            named: at,
            failed: job.failed,
        });
    }
    out
}

/// The jobs an agent can run at once.
pub fn lanes_of(agent: &AgentStatus) -> u32 {
    agent.cpu_lanes + agent.gpus.len() as u32
}

/// The name agents that were started together share: "windows" of "windows-3".
fn stem(name: &str) -> Option<&str> {
    let (stem, number) = name.rsplit_once(['-', '_'])?;
    let numbered = !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit());
    (numbered && !stem.is_empty()).then_some(stem)
}

/// The agents as the lanes show them: those that are numbered parts of one
/// name on alike machines are together, as several agents on one PC are. What
/// PC an agent is on is not told.
pub fn together(agents: &[AgentStatus]) -> Vec<Vec<&AgentStatus>> {
    let mut groups: Vec<Vec<&AgentStatus>> = Vec::new();
    for agent in agents {
        let of = |a: &AgentStatus| {
            let cores = a.load.core_percent.len();
            let size = (a.memory_bytes, a.load.disk_total_bytes, cores);
            stem(&a.name).map(|s| (s.to_owned(), a.os.clone(), a.arch.clone(), size))
        };
        let group = of(agent).and_then(|key| {
            groups
                .iter_mut()
                .find(|group| of(group[0]).as_ref() == Some(&key))
        });
        match group {
            Some(group) => group.push(agent),
            None => groups.push(vec![agent]),
        }
    }
    groups
}

/// What the lanes call agents that are [`together`].
pub fn called(agents: &[AgentStatus]) -> String {
    match agents {
        [one] => one.name.clone(),
        _ => {
            let first = agents.first().map_or("", |a| a.name.as_str());
            format!("{} · {} agents", stem(first).unwrap_or(first), agents.len())
        }
    }
}

/// Why the agents of `cell` cannot be listed, if they cannot.
fn unlisted(snapshot: &Snapshot, cell: &str) -> Option<String> {
    let Some(status) = snapshot.agents(cell) else {
        return Some(match snapshot.cell(cell) {
            Some(Err(why)) => format!("This cell does not answer: {why}"),
            _ => "Asking the cell…".to_owned(),
        });
    };
    status
        .agents
        .is_empty()
        .then(|| "No agent has joined.".to_owned())
}

fn machines(snapshot: &Snapshot, cell: &str, wants: &Wants, lanes: bool, rows: &mut Vec<Row>) {
    rows.extend(unlisted(snapshot, cell).map(Row::Note));
    let agents = snapshot.agents(cell).map_or(&[][..], |s| &s.agents);
    if !lanes {
        rows.extend(agents.iter().cloned().map(Row::Agent));
        return;
    }
    for group in together(agents) {
        let key = |agent: &AgentStatus| (cell.to_owned(), agent.name.clone());
        let open = group.iter().all(|a| wants.machines.contains(&key(a)));
        rows.push(Row::Machine {
            cell: cell.to_owned(),
            agents: group.iter().copied().cloned().collect(),
            open,
        });
        if open {
            machine_lanes(snapshot, cell, &group, rows);
        }
        rows.push(Row::Gap);
    }
}

/// How many jobs of `build` are on each machine, most first, and what kept the
/// ones on this machine there.
pub fn spread(snapshot: &Snapshot, build: &str) -> (Vec<(String, usize)>, Vec<(String, usize)>) {
    let of = |jobs: &[LaneJob]| jobs.iter().filter(|j| part_of(j) == build).count();
    let mut on: Vec<(String, usize)> = vec![("This machine".to_owned(), of(&snapshot.here))];
    for (cell, status) in snapshot.statuses() {
        for group in together(&status.agents) {
            let count = group
                .iter()
                .flat_map(|agent| {
                    // A cluster without cells has agents under no name.
                    let cell = if snapshot.status.cells.is_empty() {
                        ""
                    } else {
                        cell
                    };
                    let key = (cell.to_owned(), agent.name.clone());
                    [snapshot.jobs.get(&key), snapshot.past.get(&key)]
                })
                .flatten()
                .map(|jobs| of(jobs))
                .sum();
            let first = group[0].name.as_str();
            let name = if group.len() > 1 {
                stem(first).unwrap_or(first)
            } else {
                first
            };
            on.push((name.to_owned(), count));
        }
    }
    on.retain(|(_, count)| *count > 0);
    on.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    let mut kept: Vec<(String, usize)> = Vec::new();
    for job in snapshot.here.iter().filter(|j| part_of(j) == build) {
        let Some(why) = &job.kept else {
            continue;
        };
        match kept.iter_mut().find(|(known, _)| known == why) {
            Some((_, count)) => *count += 1,
            None => kept.push((why.clone(), 1)),
        }
    }
    kept.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
    (on, kept)
}

/// This machine and its lanes.
pub fn here_rows(snapshot: &Snapshot, lanes: Lanes, open: bool, rows: &mut Vec<Row>) {
    let running = snapshot.here.iter().filter(|j| j.end_ns.is_none()).count();
    rows.push(Row::Here {
        running,
        lanes,
        open,
    });
    if open {
        let first = rows.len();
        for (kind, count) in [(LaneKind::Cpu, lanes.cpu), (LaneKind::Gpu, lanes.gpu)] {
            // A job may be given a lane past the last one.
            let of = |j: &&LaneJob| j.kind == kind;
            let past_last = snapshot.here.iter().filter(of).map(|j| j.index + 1).max();
            for index in 0..count.max(past_last.unwrap_or(0)) {
                let on = |j: &&LaneJob| of(j) && j.index == index;
                let (past, live): (Vec<_>, Vec<_>) = snapshot
                    .here
                    .iter()
                    .filter(on)
                    .cloned()
                    .partition(|j| j.end_ns.is_some());
                rows.push(Row::Lane {
                    place: format!("This machine · {} lane {}", kind.label(), index + 1),
                    load: match kind {
                        LaneKind::Cpu => snapshot.here_cores.get(index as usize).copied(),
                        LaneKind::Gpu => None,
                    },
                    tag: match kind {
                        LaneKind::Cpu => format!("{index:02}"),
                        LaneKind::Gpu if count == 1 => "GPU".to_owned(),
                        LaneKind::Gpu => format!("GPU{index}"),
                    },
                    stripe: (rows.len() - first) % 2 == 1,
                    job: live.into_iter().next(),
                    past,
                });
            }
        }
        rows.push(Row::Axis);
    }
    rows.push(Row::Gap);
}

/// How busy the card of a GPU lane is. An agent tells of every card that the
/// machine has, also of those it gives no lane.
fn gpu_load(agent: &AgentStatus, index: u32) -> Option<u8> {
    let name = &agent.gpus.get(index as usize)?.name;
    let alike = agent.gpus.iter().take(index as usize);
    let nth = alike.filter(|gpu| gpu.name == *name).count();
    let mut told = agent.load.gpus.iter().filter(|gpu| gpu.name == *name);
    told.nth(nth)?.busy_percent
}

/// The lanes of `agents`, numbered straight through, GPU lanes last.
fn machine_lanes(snapshot: &Snapshot, cell: &str, agents: &[&AgentStatus], rows: &mut Vec<Row>) {
    let first = rows.len();
    let gpus: usize = agents.iter().map(|a| a.gpus.len()).sum();
    // Each agent says the load of the whole machine.
    let cores = agents.first().map_or(&[][..], |a| &a.load.core_percent);
    for kind in [LaneKind::Cpu, LaneKind::Gpu] {
        let mut number = 0;
        for agent in agents {
            let key = (cell.to_owned(), agent.name.clone());
            let on = |index: u32| move |j: &&LaneJob| j.kind == kind && j.index == index;
            let count = match kind {
                LaneKind::Cpu => agent.cpu_lanes,
                LaneKind::Gpu => agent.gpus.len() as u32,
            };
            for index in 0..count {
                rows.push(Row::Lane {
                    place: format!("{} · {} lane {}", agent.name, kind.label(), index + 1),
                    load: match kind {
                        LaneKind::Cpu => cores.get(number).copied(),
                        LaneKind::Gpu => gpu_load(agent, index),
                    },
                    tag: match kind {
                        LaneKind::Cpu => format!("{number:02}"),
                        LaneKind::Gpu if gpus == 1 => "GPU".to_owned(),
                        LaneKind::Gpu => format!("GPU{number}"),
                    },
                    stripe: (rows.len() - first) % 2 == 1,
                    job: snapshot
                        .jobs
                        .get(&key)
                        .and_then(|jobs| jobs.iter().find(on(index)).cloned()),
                    past: snapshot
                        .past
                        .get(&key)
                        .into_iter()
                        .flatten()
                        .filter(on(index))
                        .cloned()
                        .collect(),
                });
                number += 1;
            }
        }
    }
    // The state of the agents and the events of the builds are two askings, and
    // a cluster does not tell of a job borrowed from another cell until it ends.
    let unknown: usize = agents
        .iter()
        .filter_map(|agent| {
            let jobs = snapshot.jobs.get(&(cell.to_owned(), agent.name.clone()))?;
            Some((agent.running as usize).saturating_sub(jobs.len()))
        })
        .sum();
    if unknown > 0 {
        rows.push(Row::Note(if cell.is_empty() {
            format!("Running jobs whose lane is not known yet: {unknown}.")
        } else {
            format!(
                "Running jobs whose lane is not known: {unknown}. A job borrowed from another \
                 cell is told when it ends."
            )
        }));
    }
    rows.push(Row::Axis);
}

/// The cells, if the cluster has them, and the machines of the open ones; with
/// `lanes`, the lanes of the open machines.
pub fn tree(snapshot: &Snapshot, wants: &Wants, lanes: bool) -> Vec<Row> {
    let mut rows = Vec::new();
    if snapshot.status.cells.is_empty() {
        machines(snapshot, "", wants, lanes, &mut rows);
        return rows;
    }
    for cell in &snapshot.status.cells {
        let open = wants.cells.contains(&cell.name);
        rows.push(Row::Cell {
            cell: cell.clone(),
            open,
        });
        if open {
            machines(snapshot, &cell.name, wants, lanes, &mut rows);
        }
    }
    rows
}

/// What is wrong, worst first. `lost` is why the cluster did not answer.
pub fn alerts(snapshot: Option<&Snapshot>, lost: Option<&str>) -> Vec<(Severity, String)> {
    let mut alerts = Vec::new();
    if let Some(why) = lost {
        alerts.push((
            Severity::Error,
            format!(
                "No contact with the cluster: {why}. Either too few coordinators are left to \
                 choose a leader, or their addresses cannot be reached."
            ),
        ));
    }
    let Some(snapshot) = snapshot else {
        return alerts;
    };
    let coordinators = &snapshot.status.coordinators;
    let alive = coordinators.iter().filter(|c| c.alive).count();
    let needed = coordinators.len() / 2 + 1;
    for coordinator in coordinators.iter().filter(|c| !c.alive) {
        alerts.push((
            Severity::Error,
            format!(
                "Coordinator {} ({}) does not answer.",
                coordinator.id, coordinator.addr
            ),
        ));
    }
    if !coordinators.is_empty() && alive < needed {
        alerts.push((
            Severity::Error,
            format!(
                "Quorum is lost: {alive} of {} coordinators are alive and {needed} are needed.",
                coordinators.len()
            ),
        ));
    } else if alive == needed && alive < coordinators.len() {
        alerts.push((
            Severity::Warning,
            "One more coordinator failing loses the quorum.".to_owned(),
        ));
    }
    for cell in snapshot.status.cells.iter().filter(|c| !c.alive) {
        alerts.push((Severity::Error, format!("Cell {} is down.", cell.name)));
    }
    for (_, status) in snapshot.statuses() {
        for agent in &status.agents {
            if !agent.alive {
                alerts.push((Severity::Error, format!("Agent {} is lost.", agent.name)));
            }
            if let Some(why) = &agent.sync_error {
                alerts.push((
                    Severity::Warning,
                    format!("Agent {} did not sync the plugin set: {why}", agent.name),
                ));
            }
            alerts.extend(
                agent
                    .refused
                    .iter()
                    .map(|refused| left_out(&agent.name, refused)),
            );
        }
    }
    for (_, name) in &snapshot.gone {
        alerts.push((
            Severity::Error,
            format!("Agent {name} is lost: the cluster no longer lists it."),
        ));
    }
    for build in snapshot.builds() {
        if build.failed > 0 {
            alerts.push((
                Severity::Error,
                format!(
                    "{}: {} of {} jobs failed.",
                    build.label, build.failed, build.jobs
                ),
            ));
        }
    }
    alerts.extend(no_agent_for(
        snapshot,
        std::env::consts::OS,
        std::env::consts::ARCH,
    ));
    alerts.sort_by_key(|(severity, _)| !matches!(severity, Severity::Error));
    alerts
}

/// Rust code compiles only on an agent with the platform of the machine that
/// asks, so say when no live agent has it. A cluster of cells lists its agents
/// one cell at a time, so nothing is known of it.
fn no_agent_for(snapshot: &Snapshot, os: &str, arch: &str) -> Option<(Severity, String)> {
    let agents = &snapshot.status.agents;
    let any = agents.iter().any(|a| a.alive);
    let same = agents
        .iter()
        .any(|a| a.alive && a.os == os && a.arch == arch);
    (snapshot.status.cells.is_empty() && any && !same).then(|| {
        (
            Severity::Info,
            format!(
                "No agent runs {os} on {arch}, the platform of this machine, so its Rust code \
                 compiles here."
            ),
        )
    })
}

/// What to say of a plugin `agent` runs without: one it could not fetch is
/// being fetched again, and jobs wait for it; another is refused for good.
pub fn left_out(agent: &str, plugin: &RefusedPlugin) -> (Severity, String) {
    let RefusedPlugin {
        id,
        version,
        reason,
        retrying,
        ..
    } = plugin;
    if *retrying {
        (
            Severity::Info,
            format!("Agent {agent} is still fetching plugin {id} {version}: {reason}"),
        )
    } else {
        (
            Severity::Warning,
            format!("Agent {agent} refused plugin {id} {version}: {reason}"),
        )
    }
}

/// How many of the known live agents run the plugin `id` of the current set,
/// and how many there are.
pub fn synced(snapshot: &Snapshot, id: &str) -> (usize, usize) {
    let set = snapshot.set.number;
    let live: Vec<_> = snapshot
        .statuses()
        .flat_map(|(_, status)| status.agents.iter())
        .filter(|a| a.alive)
        .collect();
    let have = live
        .iter()
        .filter(|a| a.ready_set >= set && !a.refused.iter().any(|r| r.set == set && r.id == id))
        .count();
    (have, live.len())
}

#[cfg(test)]
mod tests {
    use pulsar_nebula::proto::wire::{ClusterStatus, CoordinatorStatus, MachineLoad};

    use super::super::watch::Seen;
    use super::*;

    fn agent(name: &str, alive: bool) -> AgentStatus {
        AgentStatus {
            load: MachineLoad {
                core_percent: vec![80, 5, 30],
                ..Default::default()
            },
            name: name.into(),
            os: "linux".into(),
            arch: "x86_64".into(),
            cpu_lanes: 2,
            gpus: Vec::new(),
            memory_bytes: 0,
            free_memory_bytes: 0,
            running: 0,
            ready_set: 1,
            sync_error: None,
            refused: Vec::new(),
            paused: false,
            alive,
        }
    }

    fn snapshot(alive: &[bool]) -> Snapshot {
        let coordinators = alive
            .iter()
            .enumerate()
            .map(|(i, &alive)| CoordinatorStatus {
                id: i as u64 + 1,
                addr: format!("c{i}"),
                alive,
            })
            .collect();
        Snapshot {
            status: ClusterStatus {
                coordinators,
                agents: vec![agent("a", true), agent("b", false)],
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn a_dead_coordinator_and_agent_are_alerts_and_quorum_is_counted() {
        let said = |alive: &[bool]| {
            alerts(Some(&snapshot(alive)), None)
                .into_iter()
                .map(|(_, text)| text)
                .collect::<Vec<_>>()
                .join("\n")
        };
        let one = said(&[true, true, false]);
        assert!(
            one.contains("Coordinator 3") && one.contains("One more"),
            "{one}"
        );
        assert!(one.contains("Agent b is lost"), "{one}");
        assert!(said(&[true, false, false]).contains("Quorum is lost"));
        assert!(!said(&[true, true, true]).contains("Coordinator"));
    }

    fn job(title: &str, start: u64, end: u64) -> LaneJob {
        LaneJob {
            build: "b".to_owned(),
            title: title.to_owned(),
            stage: "Compiling".to_owned(),
            kind: LaneKind::Cpu,
            index: 0,
            since_ns: start,
            run_ns: None,
            end_ns: Some(end),
            failed: false,
            step: None,
            kept: None,
        }
    }

    #[test]
    fn short_jobs_share_a_bar_and_long_ones_keep_their_own() {
        // 1000 px show 1000 ns, so a nanosecond is a pixel.
        let jobs = [
            job("a", 0, 10),
            job("b", 11, 50),
            job("c", 52, 60),
            job("long", 62, 400),
            job("d", 401, 410),
            job("far", 700, 710),
        ];
        let refs: Vec<_> = jobs.iter().collect();
        let bars = bars(&refs, 1000, 1000.0, 1000);
        let spans: Vec<_> = bars.iter().map(|b| (b.jobs.clone(), b.named)).collect();
        assert_eq!(spans, [(0..3, 1), (3..4, 3), (4..5, 4), (5..6, 5)]);
        assert_eq!((bars[0].start_ns, bars[0].end_ns), (0, 60));
    }

    #[test]
    fn a_shared_bar_says_the_names_it_has_room_for() {
        let jobs = || vec![("cc", 3), ("syn", 9), ("serde", 5), ("quote", 1)];
        assert_eq!(names(jobs(), 3), "syn +3");
        assert_eq!(names(jobs(), 14), "syn, serde +2");
        assert_eq!(names(jobs(), 60), "syn, serde, cc, quote");
    }

    #[test]
    fn numbered_agents_of_one_kind_are_one_machine_with_its_lanes_in_a_row() {
        let mut snapshot = snapshot(&[true]);
        let of = |name: &str| agent(name, true);
        let mut other = of("linux-1");
        other.os = "linux".into();
        let mut big = of("win-9");
        big.memory_bytes += 1;
        snapshot.status.agents = vec![of("win-1"), of("win-2"), other, big, of("solo")];
        let groups = together(&snapshot.status.agents);
        let sizes: Vec<_> = groups.iter().map(Vec::len).collect();
        assert_eq!(sizes, [2, 1, 1, 1]);

        let mut wants = Wants::default();
        wants.machines.insert((String::new(), "win-1".into()));
        wants.machines.insert((String::new(), "win-2".into()));
        let rows = tree(&snapshot, &wants, true);
        let Row::Machine { agents, open, .. } = &rows[0] else {
            panic!("no machine");
        };
        assert!(*open && called(agents) == "win · 2 agents");
        let cpu = |row: &Row| match row {
            Row::Lane { tag, place, .. } if !tag.starts_with("GPU") => {
                Some((tag.clone(), place.clone()))
            }
            _ => None,
        };
        let lanes: Vec<_> = rows.iter().filter_map(cpu).collect();
        // The number of a lane has the load of that core, where there is one.
        let loads = rows.iter().filter_map(|row| match row {
            Row::Lane { tag, load, .. } if !tag.starts_with("GPU") => Some(*load),
            _ => None,
        });
        let told = [Some(80), Some(5), Some(30), None];
        assert!(loads.zip(told).all(|(load, told)| load == told));
        let each = snapshot.status.agents[0].cpu_lanes as usize;
        assert_eq!(lanes.len(), 2 * each);
        assert_eq!(lanes[each].0, format!("{each:02}"));
        assert!(lanes[each].1.starts_with("win-2 "), "{lanes:?}");
    }

    #[test]
    fn crates_compiled_for_cargo_are_one_part() {
        let mut one = job("rustc syn", 0, 1);
        one.build = "rustc syn".to_owned();
        assert_eq!(part_of(&one), "Rust compiles");
        one.build = "Package: coin run".to_owned();
        assert_eq!(part_of(&one), "Package: coin run");
    }

    #[test]
    fn a_cluster_with_no_agent_of_this_platform_says_rust_compiles_here() {
        let snapshot = snapshot(&[true]);
        assert!(no_agent_for(&snapshot, "linux", "x86_64").is_none());
        let (_, said) = no_agent_for(&snapshot, "windows", "x86_64").unwrap();
        assert!(
            said.contains("windows") && said.contains("compiles here"),
            "{said}"
        );
    }

    #[test]
    fn a_plugin_still_being_fetched_is_not_called_refused() {
        let mut plugin = RefusedPlugin {
            set: 1,
            id: "p".into(),
            version: "1.0".into(),
            reason: "timed out".into(),
            retrying: true,
        };
        let (severity, text) = left_out("a", &plugin);
        assert!(matches!(severity, Severity::Info));
        assert!(
            text.contains("fetching") && !text.contains("refused"),
            "{text}"
        );
        plugin.retrying = false;
        let (severity, text) = left_out("a", &plugin);
        assert!(matches!(severity, Severity::Warning));
        assert!(text.contains("refused"), "{text}");
    }

    #[test]
    fn an_agent_that_is_no_longer_listed_is_gone() {
        let mut seen = Seen::default();
        let mut status = snapshot(&[true]).status;
        assert!(seen.gone("", &status).is_empty());
        status.agents.remove(0);
        assert_eq!(seen.gone("", &status), [(String::new(), "a".to_owned())]);
    }

    #[test]
    fn only_open_machines_have_lane_rows() {
        let snapshot = snapshot(&[true]);
        let mut wants = Wants::default();
        assert_eq!(tree(&snapshot, &wants, true).len(), 4);
        wants.machines.insert((String::new(), "a".into()));
        assert_eq!(tree(&snapshot, &wants, true).len(), 7);
        // A running job with no known lane is said, not shown as idle.
        let mut busy = snapshot.clone();
        busy.status.agents[0].running = 1;
        busy.jobs.insert((String::new(), "a".into()), Vec::new());
        assert!(matches!(tree(&busy, &wants, true)[3], Row::Note(_)));
        assert_eq!(tree(&snapshot, &wants, false).len(), 2);
        assert_eq!(synced(&snapshot, "p"), (1, 1));
    }
}
