//! The units of a cargo command: every crate, build script, proc macro and
//! program it compiles, each a job of the command's build, with the machine it
//! ran on and, for one that stayed here, the reason.
//!
//! With a cluster, `nebula-rustc` writes one JSON line for each compile when it
//! ends. Without one there is only cargo to ask, which tells when a package
//! begins and when each of its units is done: the start of a unit is then the
//! end of the one before it in its package.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read as _;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use pulsar_nebula::proto::{JobSpec, LaneKind, Outcome};
use pulsar_nebula::{Live, Ran};
use serde_json::Value;

/// What a log line says before the reason a unit did not go to the cluster.
/// The lanes of the Nebula window look for it.
const KEPT: &str = "Kept on this PC: ";

const MS: u64 = 1_000_000;

fn now_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as u64)
}

/// When cargo said it began each package, by [`package_key`].
pub type Begun = Arc<Mutex<HashMap<String, u64>>>;

/// Note the package that a line of cargo's ("   Compiling serde v1.0.230")
/// begins.
pub fn note_begun(line: &str, begun: &Begun) {
    let Some(rest) = line.trim_start().strip_prefix("Compiling ") else {
        return;
    };
    let mut words = rest.split_whitespace();
    if let (Some(name), Some(version)) = (words.next(), words.next()) {
        let version = version.strip_prefix('v').unwrap_or(version);
        begun.lock().insert(package_key(name, version), now_ns());
    }
}

fn package_key(name: &str, version: &str) -> String {
    format!("{name} {version}")
}

/// Crate names as rustc has them.
fn crate_name(target: &str) -> String {
    target.replace('-', "_")
}

/// What `cargo metadata` says of the packages of a build.
#[derive(Default)]
pub struct Packages {
    /// [`package_key`] by package id.
    keys: HashMap<String, String>,
    proc_macros: HashSet<String>,
    /// Programs, by package and crate name: compiling one ends in a link.
    programs: HashSet<(String, String)>,
}

impl Packages {
    pub fn read(metadata: &Value) -> Self {
        let mut read = Self::default();
        for package in metadata["packages"].as_array().into_iter().flatten() {
            let text = |key: &str| package[key].as_str().unwrap_or_default();
            let key = package_key(text("name"), text("version"));
            for target in package["targets"].as_array().into_iter().flatten() {
                let is = |kind: &str| {
                    let kinds = target["kind"].as_array();
                    kinds.is_some_and(|kinds| kinds.iter().any(|k| k == kind))
                };
                if is("proc-macro") {
                    read.proc_macros.insert(key.clone());
                }
                if is("bin") || is("cdylib") || is("dylib") {
                    let name = crate_name(target["name"].as_str().unwrap_or_default());
                    read.programs.insert((key.clone(), name));
                }
            }
            read.keys.insert(text("id").to_owned(), key);
        }
        read
    }

    /// A unit as the lanes name it, "Kind: package version".
    fn title(&self, package: &str, name: &str) -> String {
        let kind = if name.starts_with("build_script_") {
            "Build script"
        } else if self.proc_macros.contains(package) {
            "Proc macro"
        } else if self
            .programs
            .contains(&(package.to_owned(), name.to_owned()))
        {
            // A package can hold several programs.
            return format!("Link: {name}");
        } else {
            "Crate"
        };
        format!("{kind}: {package}")
    }
}

/// The file `nebula-rustc` tells its compiles in, read as it grows. It is
/// deleted with this.
pub struct Told {
    file: tempfile::NamedTempFile,
    /// The end of a line that is still being written.
    rest: Vec<u8>,
}

impl Told {
    pub fn new() -> std::io::Result<Self> {
        Ok(Self {
            file: tempfile::Builder::new()
                .prefix("pulsar-compiles-")
                .tempfile()?,
            rest: Vec::new(),
        })
    }

    pub fn path(&self) -> &std::path::Path {
        self.file.path()
    }

    /// The whole lines written since the last call.
    fn lines(&mut self) -> Vec<Value> {
        if let Err(error) = self.file.as_file_mut().read_to_end(&mut self.rest) {
            tracing::warn!("what the cluster compiled cannot be read: {error}");
        }
        let Some(end) = self.rest.iter().rposition(|byte| *byte == b'\n') else {
            return Vec::new();
        };
        let whole: Vec<u8> = self.rest.drain(..=end).collect();
        whole
            .split(|byte| *byte == b'\n')
            .filter_map(|line| serde_json::from_slice(line).ok())
            .collect()
    }
}

/// Units that stayed here for one reason.
pub struct Stayed {
    pub count: u32,
    /// The reason of the first one.
    pub why: String,
    /// The cluster was to compile them and did not.
    pub refused: bool,
}

/// Turns what a cargo command tells into jobs of its build.
pub struct Units<'a> {
    live: &'a Live<'a>,
    packages: Packages,
    begun: Begun,
    told: Option<Told>,
    /// Why nothing is sent, without [`Told`].
    why: String,
    /// Crates that rustc reported an error in.
    failed: HashSet<String>,
    /// When the latest unit of each package ended.
    ended: HashMap<String, u64>,
    pub on_cluster: u32,
    pub here: BTreeMap<String, Stayed>,
}

impl<'a> Units<'a> {
    pub fn new(
        live: &'a Live<'a>,
        packages: Packages,
        begun: Begun,
        told: Option<Told>,
        why: String,
    ) -> Self {
        Self {
            live,
            packages,
            begun,
            told,
            why,
            failed: HashSet::new(),
            ended: HashMap::new(),
            on_cluster: 0,
            here: BTreeMap::new(),
        }
    }

    /// Take in a message of cargo's (`--message-format=json`).
    pub fn message(&mut self, message: &Value) {
        let now = now_ns();
        let target = crate_name(message["target"]["name"].as_str().unwrap_or_default());
        let package = message["package_id"]
            .as_str()
            .and_then(|id| self.packages.keys.get(id).cloned());
        match message["reason"].as_str() {
            Some("compiler-message") if message["message"]["level"] == "error" => {
                self.failed.insert(target);
            }
            Some("compiler-artifact") if message["fresh"] != true => {
                if let Some(package) = package {
                    let name = match message["target"]["kind"][0].as_str() {
                        Some("custom-build") => "build_script_build".to_owned(),
                        _ => target,
                    };
                    if self.told.is_none() {
                        let why = self.why.clone();
                        self.stayed(&package, &name, self.began(&package, now), now, "here", why);
                    }
                    self.ended.insert(package, now);
                }
            }
            Some("build-script-executed") => {
                // One that was compiled before this build is not known to run.
                if let Some((package, start)) =
                    package.and_then(|p| self.ended.get(&p).copied().map(|start| (p, start)))
                {
                    self.ended.insert(package.clone(), now);
                    self.tell(
                        format!("Run build script: {package}"),
                        "compile.script",
                        Ran {
                            machine: None,
                            start_ns: start,
                            end_ns: now,
                            log: vec![format!(
                                "{KEPT}cargo runs build scripts itself. The time includes the \
                                 wait before it started."
                            )],
                            outcome: Outcome::Succeeded,
                        },
                    );
                }
            }
            _ => {}
        }
        self.read();
    }

    /// Without a word of cargo's the unit began now.
    fn began(&self, package: &str, now: u64) -> u64 {
        let begun = self.begun.lock().get(package).copied();
        begun.max(self.ended.get(package).copied()).unwrap_or(now)
    }

    /// Take in what `nebula-rustc` told since the last call.
    pub fn read(&mut self) {
        let Some(told) = self.told.as_mut() else {
            return;
        };
        for line in told.lines() {
            let text = |key: &str| line[key].as_str().unwrap_or_default();
            let time = |key: &str| line[key].as_u64().unwrap_or_default() * MS;
            let name = text("crate");
            if name.is_empty() || text("package").is_empty() {
                continue;
            }
            let package = package_key(text("package"), text("version"));
            let (start, end) = (time("start_ms"), time("end_ms"));
            if text("place") == "cluster" {
                self.on_cluster += 1;
                let title = self.packages.title(&package, name);
                let ran = Ran {
                    machine: Some(line["machine"].as_str().unwrap_or("an agent")),
                    start_ns: start,
                    end_ns: end,
                    log: Vec::new(),
                    outcome: Outcome::Succeeded,
                };
                self.tell(title, "compile.crate", ran);
            } else if text("code") == "compile-error" {
                // The mistake is in the code, wherever it is compiled.
                let ran = Ran {
                    machine: line["machine"].as_str(),
                    start_ns: start,
                    end_ns: end,
                    log: Vec::new(),
                    outcome: Outcome::Failed(text("why").to_owned()),
                };
                self.tell(self.packages.title(&package, name), "compile.crate", ran);
            } else {
                let why = text("why").to_owned();
                self.stayed(&package, name, start, end, text("code"), why);
            }
        }
    }

    fn stayed(
        &mut self,
        package: &str,
        name: &str,
        start_ns: u64,
        end_ns: u64,
        code: &str,
        why: String,
    ) {
        let outcome = if self.failed.contains(name) {
            Outcome::Failed("the compiler reported errors".to_owned())
        } else {
            Outcome::Succeeded
        };
        let ran = Ran {
            machine: None,
            start_ns,
            end_ns,
            log: vec![format!("{KEPT}{why}")],
            outcome,
        };
        self.tell(self.packages.title(package, name), "compile.crate", ran);
        let stayed = self.here.entry(code.to_owned()).or_insert(Stayed {
            count: 0,
            why,
            // The others are choices, and what no other machine can do.
            refused: !matches!(code, "here" | "this-machine" | "small"),
        });
        stayed.count += 1;
    }

    fn tell(&self, title: String, kind: &str, ran: Ran<'_>) {
        self.live
            .tell(JobSpec::new(title, kind, LaneKind::Cpu), ran);
    }

    /// How many units ran where, and why, in one line.
    pub fn summary(&self) -> Option<String> {
        let here: u32 = self.here.values().map(|stayed| stayed.count).sum();
        if here + self.on_cluster == 0 {
            return None;
        }
        let mut line = format!(
            "Compiled {} unit(s) on the cluster and {here} on this PC",
            self.on_cluster
        );
        for stayed in self.here.values() {
            line.push_str(&format!("; {}: {}", stayed.count, stayed.why));
        }
        Some(line)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use pulsar_nebula::proto::{BuildId, EventKind};
    use pulsar_nebula::{Lanes, Local, Observer, machine_name};
    use serde_json::json;

    use super::*;

    /// Title, machine and log lines of each job.
    #[derive(Default)]
    struct Seen(Mutex<BTreeMap<u32, (String, Option<String>, Vec<String>, bool)>>);

    impl Observer for Seen {
        fn event(
            &self,
            _: BuildId,
            graph: &pulsar_nebula::proto::Graph,
            event: &pulsar_nebula::proto::Event,
        ) {
            let mut seen = self.0.lock();
            let job = seen.entry(event.job.0).or_default();
            job.0 = graph.jobs()[event.job.0 as usize].title.clone();
            match &event.kind {
                EventKind::Started { machine, .. } => job.1 = machine_name(*machine),
                EventKind::Log(line) => job.2.push(line.clone()),
                EventKind::Finished(outcome) => job.3 = outcome.is_success(),
                EventKind::Step(_) => {}
            }
        }
    }

    fn packages() -> Packages {
        let package = |name: &str, targets: Value| json!({"id": format!("id {name}"), "name": name, "version": "1.0.0", "targets": targets});
        Packages::read(&json!({"packages": [
            package("ab-glyph", json!([{"kind": ["lib"], "name": "ab_glyph"},
                                       {"kind": ["custom-build"], "name": "build-script-build"}])),
            package("derive", json!([{"kind": ["proc-macro"], "name": "derive"}])),
            package("my-game", json!([{"kind": ["bin"], "name": "my-game"}])),
        ]}))
    }

    fn executor() -> (Local, Arc<Seen>) {
        let executor = Local::new(Lanes { cpu: 4, gpu: 1 });
        let seen = Arc::new(Seen::default());
        executor.observe(seen.clone());
        (executor, seen)
    }

    #[test]
    fn every_compile_that_nebula_rustc_tells_is_a_unit_with_its_reason() {
        let (executor, seen) = executor();
        let live = executor.open(BuildId::new());
        let told = Told::new().unwrap();
        let path = told.path().to_owned();
        let mut file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
        let mut units = Units::new(
            &live,
            packages(),
            Begun::default(),
            Some(told),
            String::new(),
        );
        let line = |name: &str, package: &str, place: &str, code: &str| {
            json!({"crate": name, "package": package, "version": "1.0.0", "place": place,
                   "machine": (place == "cluster").then_some("windows-2"), "code": code,
                   "why": "because", "start_ms": 1000, "end_ms": 2000})
            .to_string()
        };
        writeln!(file, "{}", line("ab_glyph", "ab-glyph", "cluster", "")).unwrap();
        let half = line("derive", "derive", "pc", "failed-there");
        write!(file, "{}", &half[..20]).unwrap();
        units.read();
        assert_eq!(units.on_cluster, 1);
        writeln!(file, "{}", &half[20..]).unwrap();
        writeln!(
            file,
            "{}",
            line("build_script_build", "ab-glyph", "pc", "small")
        )
        .unwrap();
        units.message(
            &json!({"reason": "compiler-message", "message": {"level": "error"},
                              "target": {"name": "my-game"}}),
        );
        writeln!(file, "{}", line("my_game", "my-game", "pc", "cluster")).unwrap();
        writeln!(
            file,
            "{}",
            line("derive", "derive", "cluster-failed", "compile-error")
        )
        .unwrap();
        units.read();

        let seen = seen.0.lock();
        let jobs: Vec<_> = seen
            .values()
            .map(|(title, machine, log, done)| {
                (title.as_str(), machine.as_deref(), log.len(), *done)
            })
            .collect();
        assert_eq!(
            jobs,
            [
                ("Crate: ab-glyph 1.0.0", Some("windows-2"), 0, true),
                ("Proc macro: derive 1.0.0", None, 1, true),
                ("Build script: ab-glyph 1.0.0", None, 1, true),
                ("Link: my_game", None, 1, false),
                ("Proc macro: derive 1.0.0", None, 0, false),
            ]
        );
        assert_eq!(seen[&1].2, ["Kept on this PC: because"]);
        assert!(units.here["failed-there"].refused && !units.here["small"].refused);
    }

    #[test]
    fn without_a_cluster_cargo_tells_the_units() {
        let (executor, seen) = executor();
        let live = executor.open(BuildId::new());
        let begun = Begun::default();
        note_begun("   Compiling ab-glyph v1.0.0 (D:/ab glyph)", &begun);
        assert!(begun.lock().contains_key("ab-glyph 1.0.0"));
        let mut units = Units::new(&live, packages(), begun, None, "no cluster".to_owned());
        let artifact = |kind: &str, name: &str, fresh: bool| {
            json!({"reason": "compiler-artifact", "package_id": "id ab-glyph", "fresh": fresh,
                   "target": {"kind": [kind], "name": name}})
        };
        units.message(&artifact("lib", "ab_glyph", true));
        units.message(&artifact("custom-build", "build-script-build", false));
        units.message(&json!({"reason": "build-script-executed", "package_id": "id ab-glyph"}));
        units.message(&artifact("lib", "ab_glyph", false));
        let seen = seen.0.lock();
        let titles: Vec<_> = seen.values().map(|job| job.0.as_str()).collect();
        assert_eq!(
            titles,
            [
                "Build script: ab-glyph 1.0.0",
                "Run build script: ab-glyph 1.0.0",
                "Crate: ab-glyph 1.0.0"
            ]
        );
        assert_eq!(units.here["here"].count, 2);
    }
}
