//! The cases the plugins contribute: `regression/cases.toml` beside a plugin's
//! `pulsar-plugin.toml`, found by walking `plugins/` (no plugin is named here).
//! A case names an executable the workspace builds, its arguments and
//! environment, where its frames land and the metrics taken from them; its
//! stored reference is `regression/refs/<case>/` in the same plugin.

use crate::Result;
use engine_fs::virtual_fs;
use serde::Deserialize;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// The file a plugin lists its cases in, relative to its descriptor's folder.
pub const CASES_FILE: &str = "regression/cases.toml";
/// Where a plugin's stored references live, a folder a case.
pub const REFS_DIR: &str = "regression/refs";

/// The regression cases of a plugin.
#[derive(Deserialize, schemars::JsonSchema)]
#[schemars(title = "regression/cases.toml", deny_unknown_fields)]
pub struct CasesFile {
    /// One `[[case]]` per case.
    #[serde(default, rename = "case")]
    cases: Vec<Case>,
}

/// One regression case, as a plugin's `cases.toml` declares it.
#[derive(Deserialize, Clone, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Case {
    /// The case's name, used to run it; no two cases share one.
    pub name: String,
    /// What the case guards: the faults it would catch.
    pub guards: String,
    /// The executable (a binary or an example of `package`), without suffix.
    pub exe: String,
    /// The package that builds it (for `render_regress exes`).
    pub package: String,
    /// Whether `exe` is an example (built into `<profile>/examples/`).
    #[serde(default)]
    pub example: bool,
    /// The executable's arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Its environment variables.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Folders copied fresh into the run before it starts: `[from, to]`.
    #[serde(default)]
    pub fresh: Vec<[String; 2]>,
    /// The run's limit in seconds (it is killed past it).
    #[serde(default = "default_timeout")]
    pub timeout_s: u64,
    /// The runs a bless takes (the noise floor needs at least 3).
    #[serde(default = "default_runs")]
    pub runs: u32,
    /// A reference other cases compare against (a path-traced image): run
    /// only when named, and blessed without a noise floor.
    #[serde(default)]
    pub reference_only: bool,
    /// Whether a run without names runs it (default true). A case whose
    /// spread is not yet usable as a gate stays runnable by name, its
    /// `guards` saying why.
    #[serde(default = "default_gate")]
    pub gate: bool,
    /// One `[[case.metric]]` per measure taken.
    #[serde(rename = "metric")]
    pub metrics: Vec<Metric>,
}

fn default_timeout() -> u64 {
    1800
}

fn default_gate() -> bool {
    true
}

fn default_runs() -> u32 {
    3
}

/// What a metric measures; each has one implementation (`metrics.rs`).
#[derive(Deserialize, Clone, Copy, PartialEq, Eq, Debug, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum MetricKind {
    /// The frames' mean against the stored reference image.
    Image,
    /// The frames' mean against another case's stored image (a path tracer's).
    PathTraced,
    /// A burst's temporal measures: speckles, temporal deviation.
    Temporal,
    /// Frames of a moving camera, each against the same view at rest: the file
    /// of `settled` in the same place in the order. The pairs' mean.
    Moving,
    /// A number from the run's log (GPU times, frame statistics).
    Log,
}

#[derive(Deserialize, Clone, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
// A path-traced metric bounds its error.
#[schemars(extend(
    "if" = { "properties": { "type": { "const": "path_traced" } } },
    "then" = { "required": ["max"], "properties": { "max": { "required": ["mre"] } } }
))]
pub struct Metric {
    /// What is measured.
    #[serde(rename = "type")]
    pub kind: MetricKind,
    /// Its name in the stored values (and the stored image's file name).
    #[serde(default)]
    pub id: Option<String>,
    /// The frames, relative to the run's folder (`*` in the file name).
    #[serde(default)]
    pub frames: Option<String>,
    /// For `moving`: the settled frames, named as `frames` are.
    #[serde(default)]
    pub settled: Option<String>,
    /// For `path_traced`: the case whose stored image is the reference.
    #[serde(default)]
    pub reference: Option<String>,
    /// For `log`: the value is the number right after this text, on the
    /// last line where one follows it.
    #[serde(default)]
    pub prefix: Option<String>,
    /// For `log`: the value taken over the sum of these prefixes' numbers
    /// (a share of a total).
    #[serde(default)]
    pub over: Vec<String>,
    /// For `log`: this machine's numbers only (GPU times): reported with a
    /// wide band, never failing.
    #[serde(default)]
    pub report_only: bool,
    /// Bounds a value must keep whatever the reference: value name to its
    /// maximum. A designed gate, which blessing cannot move (`bless` refuses a
    /// build past one). Every `path_traced` metric bounds its error (`mre`, and
    /// `<region>.mre`): what the picture may be from the truth.
    #[serde(default)]
    pub max: BTreeMap<String, f64>,
    /// For `path_traced`: parts of the image measured on their own as well
    /// (`<id>.<region>.ratio`, `<id>.<region>.mre`), each a mask another
    /// case stores (a debug view of the same pose that marks them).
    #[serde(default)]
    pub regions: Vec<Region>,
}

/// A part of the image a `path_traced` metric also measures alone: the
/// reduced pixels where the stored image of case `mask` (its first image
/// metric, a reference case of the same view, such as a debug view that
/// marks a kind of surface) is above `above` in linear light, or (`outside`)
/// the others. `channel` says what is measured: `max` (default) the largest
/// channel, `r`, `g` or `b` that channel's excess over the other two (a
/// colour the mask view gives one kind of pixel and not another).
#[derive(Deserialize, Clone, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Region {
    /// The region's name in the measured values.
    pub name: String,
    /// The case whose stored image marks it.
    pub mask: String,
    /// The mask is the pixels above this, in linear light.
    pub above: f32,
    /// What of the mask is measured: `max`, `r`, `g` or `b`.
    #[serde(default)]
    pub channel: Option<String>,
    /// Take the pixels outside the mask instead.
    #[serde(default)]
    pub outside: bool,
}

impl Metric {
    pub fn id(&self) -> String {
        self.id.clone().unwrap_or_else(|| match self.kind {
            MetricKind::Image => "image".into(),
            MetricKind::PathTraced => "path_traced".into(),
            MetricKind::Temporal => "temporal".into(),
            MetricKind::Moving => "moving".into(),
            MetricKind::Log => "log".into(),
        })
    }
}

/// A case and the plugin folder that contributed it.
#[derive(Clone)]
pub struct Found {
    pub case: Case,
    pub plugin: PathBuf,
}

impl Found {
    pub fn refs(&self) -> PathBuf {
        self.plugin.join(REFS_DIR).join(&self.case.name)
    }

    /// The error bounds the case leaves out (`Metric::max`): without one, any
    /// distance from the path tracer's image passes once it is blessed.
    fn unbounded(&self) -> Vec<String> {
        let mut missing = Vec::new();
        for metric in &self.case.metrics {
            if metric.kind != MetricKind::PathTraced {
                continue;
            }
            let regions = metric.regions.iter().map(|r| format!("{}.mre", r.name));
            for value in std::iter::once("mre".to_owned()).chain(regions) {
                if !metric.max.contains_key(&value) {
                    missing.push(format!("{}.{value}", metric.id()));
                }
            }
        }
        missing
    }
}

/// Every case under `plugins/`: each folder holding a `pulsar-plugin.toml`
/// and a `regression/cases.toml`, to four levels deep.
pub fn discover(repo: &Path) -> Result<Vec<Found>> {
    let mut found = Vec::new();
    let mut folders = vec![(repo.join("plugins"), 0)];
    while let Some((folder, depth)) = folders.pop() {
        if virtual_fs::is_file(&folder.join("pulsar-plugin.toml")) {
            let cases = folder.join(CASES_FILE);
            if virtual_fs::is_file(&cases) {
                let text = virtual_fs::read_to_string(&cases)?;
                let file: CasesFile =
                    toml::from_str(&text).map_err(|e| format!("{}: {e}", cases.display()))?;
                found.extend(file.cases.into_iter().map(|case| Found {
                    case,
                    plugin: folder.clone(),
                }));
            }
            continue;
        }
        if depth >= 4 {
            continue;
        }
        let Ok(entries) = virtual_fs::list_dir(&folder) else {
            continue;
        };
        for entry in entries.into_iter().filter(|e| e.is_dir) {
            if entry.name.starts_with('.') || entry.name == "target" {
                continue;
            }
            folders.push((folder.join(&entry.name), depth + 1));
        }
    }
    found.sort_by(|a, b| a.case.name.cmp(&b.case.name));
    for f in &found {
        let missing = f.unbounded();
        if !missing.is_empty() {
            return Err(format!(
                "{}: a path-traced metric bounds its error (`max`): {} has none",
                f.case.name,
                missing.join(", ")
            )
            .into());
        }
    }
    for pair in found.windows(2) {
        if pair[0].case.name == pair[1].case.name {
            return Err(format!("two cases are named {}", pair[0].case.name).into());
        }
    }
    Ok(found)
}

/// The cases asked for by name (or prefix, unless `exact` is true), or every
/// gate case (not a reference, not `gate = false`) when none is named.
pub fn select(all: &[Found], names: &[String], exact: bool) -> Result<Vec<Found>> {
    if names.is_empty() {
        return Ok(all
            .iter()
            .filter(|f| f.case.gate && !f.case.reference_only)
            .cloned()
            .collect());
    }
    let mut picked = Vec::new();
    for name in names {
        let matches: Vec<&Found> = all
            .iter()
            .filter(|f| f.case.name == *name || (!exact && f.case.name.starts_with(name.as_str())))
            .collect();
        if matches.is_empty() {
            return Err(format!("no case named {name}").into());
        }
        for m in matches {
            if !picked.iter().any(|p: &Found| p.case.name == m.case.name) {
                picked.push(m.clone());
            }
        }
    }
    Ok(picked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(metrics: &str) -> Found {
        let text = format!(
            "[[case]]\nname = \"a\"\nguards = \"\"\nexe = \"a\"\npackage = \"a\"\n{metrics}"
        );
        let mut file: CasesFile = toml::from_str(&text).expect("a case");
        Found {
            case: file.cases.remove(0),
            plugin: PathBuf::new(),
        }
    }

    #[test]
    fn a_path_traced_metric_bounds_its_error_and_each_regions() {
        let metric = "[[case.metric]]\ntype = \"path_traced\"\nid = \"pt\"\n\
                      regions = [{ name = \"leaves\", mask = \"m\", above = 0.1 }]\n";
        assert_eq!(found(metric).unbounded(), ["pt.mre", "pt.leaves.mre"]);
        let bounded = format!("{metric}max = {{ mre = 0.1, \"leaves.mre\" = 0.2 }}\n");
        assert!(found(&bounded).unbounded().is_empty());
        let image = "[[case.metric]]\ntype = \"image\"\n";
        assert!(found(image).unbounded().is_empty());
    }
}
