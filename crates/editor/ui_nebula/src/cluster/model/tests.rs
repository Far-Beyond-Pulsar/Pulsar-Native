use pulsar_nebula::proto::wire::{CoordinatorStatus, MachineLoad};

use super::*;

pub fn agent(name: &str) -> AgentStatus {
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
        alive: true,
    }
}

fn run(title: &str, job: u32, start_s: u64, end_s: Option<u64>) -> Job {
    Job {
        build: Some(BuildId::default()),
        job,
        machine: "a".to_owned(),
        ..Job::new(
            Place::Cluster,
            title,
            start_s * SECOND,
            end_s.map(|end| end * SECOND),
        )
    }
}

fn compile(name: &str, place: &str, code: &str, exit: i32, start_s: u64, end_s: u64) -> Compile {
    Compile::new(CompileNote {
        host: "pc".into(),
        package: name.into(),
        version: "1.0".into(),
        name: name.into(),
        place: place.into(),
        code: code.into(),
        why: format!("why {code}"),
        exit: Some(exit),
        start_ms: start_s * 1000,
        end_ms: end_s * 1000,
    })
}

fn data(runs: Vec<Job>, compiles: Vec<Compile>) -> Data {
    let data = Data {
        status: Some(ClusterStatus::default()),
        agents: vec![agent("a")],
        compiles,
        ..Default::default()
    };
    Data::new(
        Facts {
            data,
            runs,
            ..Default::default()
        },
        1_000 * SECOND,
    )
}

#[test]
fn a_run_an_agent_gave_up_is_not_a_failed_compile() {
    let first = Job {
        failed: true,
        ..run("rustc syn", 0, 10, Some(12))
    };
    let second = Job {
        build: first.build,
        ..run("rustc syn", 0, 13, Some(20))
    };
    let data = data(vec![first, second], Vec::new());
    let fates: Vec<_> = data.jobs.iter().map(|j| j.fate).collect();
    assert_eq!(fates, [Some(Fate::Again), None]);
    let said = data.verdict(&data.troubles[0]);
    assert!(said.contains("given up and run again. It compiled after that"));
    let alerts = data.alerts();
    assert!(alerts
        .iter()
        .all(|(severity, _)| *severity != Severity::Error));
    assert!(alerts[0].1.contains("1 job was run again"), "{alerts:?}");
}

#[test]
fn a_compile_that_was_sent_again_is_amber_in_every_build_that_failed() {
    let id = |n: u128| BuildId(format!("{n:032x}").parse().unwrap());
    let failed = |n, start, end| Job {
        build: Some(id(n)),
        failed: true,
        ..run("rustc syn", 0, start, Some(end))
    };
    // The times of the note do not reach the first run.
    let sent = |builds: &str| Compile {
        why: format!("the job failed: gone\nFailed builds: {builds}"),
        ..compile("syn", "cluster", "retried", 0, 40, 50)
    };
    let both = format!("{} {}", id(1), id(2));
    let good = Job {
        failed: false,
        ..failed(3, 41, 49)
    };
    let runs = vec![failed(1, 10, 12), failed(2, 20, 22), good];
    let some = data(runs.clone(), vec![sent(&both)]);
    let fates: Vec<_> = some.jobs.iter().map(|j| j.fate).collect();
    assert_eq!(fates, [Some(Fate::Again), Some(Fate::Again), None]);
    assert_eq!(some.troubles.len(), 1);
    let trouble = &some.troubles[0];
    assert_eq!(trouble.runs, [0, 1]);
    assert_eq!(some.gist(trouble), "the job failed: gone");
    assert_eq!(
        some.verdict(trouble),
        "2 tries of it failed on the cluster and were sent again. It compiled after that."
    );
    let alerts = some.alerts();
    assert!(alerts.iter().all(|(s, _)| *s != Severity::Error));
    assert!(alerts[0].1.contains("1 job was run again"), "{alerts:?}");

    // A build that the note does not name stays red.
    let one = data(runs, vec![sent(&id(1).to_string())]);
    let fates: Vec<_> = one.jobs.iter().map(|j| j.fate).collect();
    assert_eq!(fates, [Some(Fate::Again), Some(Fate::Failed), None]);

    // The note and the compile's own line are two, whatever their times.
    let line = compile("syn", "cluster", "", 0, 40, 50);
    assert_ne!(line.told_apart(), sent(&both).told_apart());
}

#[test]
fn a_compile_that_failed_there_and_then_worked_here_is_amber_and_says_why() {
    let failed = Job {
        failed: true,
        ..run("rustc ui", 0, 10, Some(12))
    };
    let here = compile("ui", "pc", "failed-there", 0, 9, 30);
    let data = data(vec![failed], vec![here]);
    assert_eq!(data.troubles.len(), 1);
    let trouble = &data.troubles[0];
    assert_eq!((trouble.fate, trouble.runs.len()), (Fate::Redone, 1));
    assert_eq!(data.gist(trouble), "why failed-there");
    let (there, kept): (Vec<&Job>, Vec<&Job>) = data.jobs.iter().partition(|j| j.on_cluster());
    assert_eq!(there[0].fate, Some(Fate::Redone));
    assert!(kept[0].redo && kept[0].fate.is_none());
    assert_eq!(there[0].trouble, kept[0].trouble);
}

#[test]
fn an_error_in_the_code_is_a_failure_and_a_probe_is_not() {
    let failed = Job {
        failed: true,
        ..run("rustc game", 0, 10, Some(12))
    };
    let notes = vec![
        compile("game", "cluster", "compile-error", 1, 9, 13),
        compile("autocfg", "pc", "probe", 1, 5, 6),
    ];
    let data = data(vec![failed], notes);
    let failed: Vec<_> = data
        .jobs
        .iter()
        .filter(|j| j.fate == Some(Fate::Failed))
        .map(Job::unit)
        .collect();
    assert_eq!(failed, ["game"]);
    let alerts = data.alerts();
    assert_eq!(alerts[0].1, "game failed on a: why compile-error");
}

#[test]
fn a_compile_the_editor_knows_too_is_one_job_with_its_reason() {
    let here = Job::new(
        Place::Here,
        "Crate: ab-glyph 0.2.1",
        10 * SECOND,
        Some(14 * SECOND),
    );
    let facts = Facts {
        data: Data {
            compiles: vec![
                compile("ab_glyph", "pc", "small", 0, 10, 14),
                compile("cc", "pc", "small", 0, 11, 13),
            ],
            ..Default::default()
        },
        here: vec![here],
        machine: ThisMachine {
            cpu_lanes: 4,
            ..Default::default()
        },
        ..Default::default()
    };
    let data = Data::new(facts, 100 * SECOND);
    let kept: Vec<_> = data
        .jobs
        .iter()
        .map(|j| (j.unit(), j.index, j.kept.as_ref().unwrap().code.as_str()))
        .collect();
    // The other one is beside it, as they overlap.
    assert_eq!(kept, [("ab-glyph", 0, "small"), ("cc", 1, "small")]);
    assert_eq!(data.machines[0].lanes.len(), 4);
}

#[test]
fn what_the_cache_answered_has_a_panel_and_counts_as_done() {
    let build = BuildSummary {
        build: BuildId::new(),
        label: "rustc syn".into(),
        set: 0,
        jobs: 1,
        done: 1,
        failed: 0,
    };
    let facts = Facts {
        data: Data {
            builds: vec![Build {
                summary: build,
                seen_ns: 50 * SECOND,
                cached: true,
            }],
            ..Default::default()
        },
        ..Default::default()
    };
    let data = Data::new(facts, 60 * SECOND);
    assert_eq!(data.machines[0].name, "From cache");
    assert_eq!(data.sessions[0].cached, 1);
    let said = data.told(&[0], "From cache", 60 * SECOND);
    assert!(said.iter().any(|l| l.text.starts_with("Answered at")));
}

#[test]
fn a_long_pause_ends_a_build() {
    let runs = vec![
        run("rustc a", 0, 10, Some(20)),
        run("rustc b", 1, 79, Some(90)),
        run("rustc c", 2, 200, None),
    ];
    let data = data(runs, Vec::new());
    let of: Vec<_> = data
        .sessions
        .iter()
        .map(|s| (s.cluster, s.running.len()))
        .collect();
    assert_eq!(of, [(2, 0), (0, 1)]);
}

#[test]
fn use_is_counted_by_the_share_of_each_part_of_time() {
    let jobs = [
        run("rustc a", 0, 0, Some(10)),
        run("rustc b", 1, 5, Some(20)),
    ];
    let parts = busy(jobs.iter(), 0, 20 * SECOND, 2, 20 * SECOND);
    assert_eq!(parts, [1.5, 1.0]);
}

#[test]
fn numbered_agents_of_one_kind_are_one_machine_with_its_lanes_in_a_row() {
    let mut big = agent("win-9");
    big.memory_bytes += 1;
    let agents = [
        agent("win-10"),
        agent("win-2"),
        agent("linux-1"),
        big,
        agent("solo"),
    ];
    let groups = together(&agents);
    let names: Vec<_> = groups.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["linux-1", "solo", "win · 2 agents", "win-9"]);

    let mut facts = Facts::default();
    facts.data.agents = agents.to_vec();
    facts.runs = vec![Job {
        machine: "win-10".to_owned(),
        ..run("rustc a", 0, 1, Some(2))
    }];
    let data = Data::new(facts, SECOND * 3);
    let win = &data.machines[2];
    let lanes: Vec<_> = win
        .lanes
        .iter()
        .map(|l| (l.tag.as_str(), l.load, l.jobs.len()))
        .collect();
    // A lane's number has the load of that core, where there is one.
    let told = [
        ("00", Some(80), 0),
        ("01", Some(5), 0),
        ("02", Some(30), 1),
        ("03", None, 0),
    ];
    assert_eq!(lanes, told);
    assert_eq!(win.lanes[2].place, "win-10 · CPU lane 02");
    assert_eq!(data.lane_name(&data.jobs[0]), "CPU lane 02");
    assert_eq!(data.machine_of(&data.jobs[0]), "win");
}

#[test]
fn a_dead_coordinator_and_agent_are_alerts_and_quorum_is_counted() {
    let said = |alive: &[bool]| {
        let coordinators = alive.iter().zip(1..).map(|(&alive, id)| CoordinatorStatus {
            id,
            addr: format!("c{id}"),
            alive,
        });
        let mut data = Data {
            status: Some(ClusterStatus {
                coordinators: coordinators.collect(),
                ..Default::default()
            }),
            agents: vec![agent("a"), agent("b")],
            ..Default::default()
        };
        data.agents[1].alive = false;
        let said: Vec<_> = data.alerts().into_iter().map(|(_, text)| text).collect();
        said.join("\n")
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

#[test]
fn a_cluster_with_no_agent_of_this_platform_says_rust_compiles_here() {
    let data = data(Vec::new(), Vec::new());
    assert!(data.no_agent_for("linux", "x86_64").is_none());
    let (_, said) = data.no_agent_for("windows", "x86_64").unwrap();
    assert!(said.contains("windows") && said.contains("compiles here"));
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
    assert_eq!(severity, Severity::Info);
    assert!(text.contains("fetching") && !text.contains("refused"));
    plugin.retrying = false;
    let (severity, text) = left_out("a", &plugin);
    assert_eq!(severity, Severity::Warning);
    assert!(text.contains("refused"));
}

#[test]
fn what_rustc_said_is_read_out_of_its_json() {
    let head = "the remote compile exited with 1 on cpu-1: ";
    let why = format!(
        "{head}{}",
        r#"{"message":"mismatched types","rendered":"\u001b[31merror\u001b[0m[E0308]: mismatched \"types\"\n"}"#
    );
    assert_eq!(
        readable(&why),
        format!("{head}error[E0308]: mismatched \"types\"\n")
    );
    assert_eq!(exit_of(&why), Some("1"));
    // Cut short before what was rendered.
    let cut = r#"{"message":"mismatched types","code":{"code":"E0308","expl"#;
    assert_eq!(readable(cut), "error[E0308]: mismatched types");
    assert_eq!(readable("plain"), "plain");
}
