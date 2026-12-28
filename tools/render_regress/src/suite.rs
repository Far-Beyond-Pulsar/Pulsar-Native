//! Measuring a case's run, judging it against its stored values, and
//! blessing new references from several runs of one build.

use crate::expect::{self, Expect, Meaning, Value, Verdict};
use crate::frames::{self, Linear};
use crate::manifest::{Found, MetricKind};
use crate::metrics;
use crate::run::{Context, Ran};
use crate::Result;
use engine_fs::virtual_fs;
use std::path::{Path, PathBuf};

/// What one run of a case measured.
pub struct Measured {
    /// `<metric id>.<value>`, its value and what it says.
    pub values: Vec<(String, f64, Meaning)>,
    /// Each image metric's reduced mean, by metric id.
    pub images: Vec<(String, Linear)>,
    /// The path-traced references' reduced images used, by metric id.
    pub path_traced: Vec<(String, Linear)>,
    pub notes: Vec<String>,
}

/// One value's line in a report.
pub struct Row {
    pub name: String,
    pub measured: f64,
    pub stored: Option<Value>,
    pub verdict: Verdict,
    pub limit: Option<f64>,
}

/// A case's result in a report.
pub struct Outcome {
    pub name: String,
    pub guards: String,
    pub seconds: f64,
    pub code: Option<i32>,
    pub rows: Vec<Row>,
    pub notes: Vec<String>,
}

impl Outcome {
    /// A case the tool could not run or measure.
    pub fn error(found: &Found, error: &str) -> Self {
        Outcome {
            name: found.case.name.clone(),
            guards: found.case.guards.clone(),
            seconds: 0.0,
            code: None,
            rows: Vec::new(),
            notes: vec![format!("not measured: {error}")],
        }
    }

    pub fn failed(&self) -> bool {
        self.code != Some(0) || self.rows.iter().any(|r| r.verdict == Verdict::Fail)
    }
}

/// The stored image a `path_traced` metric compares against (or a region's
/// mask): the referenced case's first image metric.
fn path_traced_reference(all: &[Found], name: &str) -> Result<PathBuf> {
    let found = all
        .iter()
        .find(|f| f.case.name == name)
        .ok_or_else(|| format!("no reference case {name}"))?;
    let metric = found
        .case
        .metrics
        .iter()
        .find(|m| m.kind == MetricKind::Image)
        .ok_or_else(|| format!("the reference case {name} stores no image"))?;
    Ok(found.refs().join(format!("{}.png", metric.id())))
}

/// Measures the run in `out`: every metric of the case (images reduced,
/// bursts' temporal measures, log numbers), deleting the frames after
/// unless `keep`.
pub fn measure(
    all: &[Found],
    found: &Found,
    out: &Path,
    log: &str,
    keep: bool,
) -> Result<Measured> {
    let mut m = Measured {
        values: Vec::new(),
        images: Vec::new(),
        path_traced: Vec::new(),
        notes: Vec::new(),
    };
    let mut used = Vec::new();
    for metric in &found.case.metrics {
        let id = metric.id();
        let files = match &metric.frames {
            Some(pattern) => frames::matching(out, pattern)?,
            None => Vec::new(),
        };
        if metric.kind != MetricKind::Log && files.is_empty() {
            return Err(format!("{id}: no frames match {:?}", metric.frames).into());
        }
        used.extend(files.iter().cloned());
        match metric.kind {
            MetricKind::Image | MetricKind::PathTraced => {
                let burst = frames::load_all(&files)?;
                let mean = frames::mean(&burst)?;
                frames::save8(&mean, &out.join(format!("mean_{id}.png")))?;
                let reduced = frames::reduce(&mean, frames::factor_for(mean.width));
                m.notes.push(format!(
                    "{id}: {} frames {}x{}, compared at {}x{}",
                    burst.len(),
                    mean.width,
                    mean.height,
                    reduced.width,
                    reduced.height
                ));
                if metric.kind == MetricKind::PathTraced {
                    let name = metric
                        .reference
                        .as_deref()
                        .ok_or("path_traced needs a reference")?;
                    let reference = frames::load_linear(&path_traced_reference(all, name)?)?;
                    for (value, v) in metrics::path_traced(&reduced, &reference)? {
                        m.values.push((format!("{id}.{value}"), v, Meaning::Truth));
                    }
                    for region in &metric.regions {
                        let mask = frames::load_linear(&path_traced_reference(all, &region.mask)?)?;
                        let inside = metrics::region_mask(
                            &mask,
                            region.channel.as_deref(),
                            region.above,
                            region.outside,
                        )?;
                        let share = inside.iter().filter(|i| **i).count() as f64
                            / inside.len().max(1) as f64;
                        m.notes.push(format!(
                            "{id}: region {} is {:.1}% of the image",
                            region.name,
                            100.0 * share
                        ));
                        for (value, v) in
                            metrics::path_traced_in(&reduced, &reference, Some(&inside))?
                        {
                            m.values.push((
                                format!("{id}.{}.{value}", region.name),
                                v,
                                Meaning::Truth,
                            ));
                        }
                    }
                    m.path_traced.push((id, reduced));
                } else {
                    m.images.push((id, reduced));
                }
            }
            MetricKind::Temporal => {
                let burst = frames::load_all(&files)?;
                for (value, v) in metrics::temporal(&burst)? {
                    let meaning = if metrics::TEMPORAL_REPORTED.contains(&value) {
                        Meaning::Machine
                    } else {
                        Meaning::Change
                    };
                    m.values.push((format!("{id}.{value}"), v, meaning));
                }
            }
            MetricKind::Moving => {
                let settled = metric
                    .settled
                    .as_deref()
                    .ok_or("a moving metric needs its settled frames")?;
                let settled = frames::matching(out, settled)?;
                let pairs = metrics::moving_pairs(&files, &settled)?;
                used.extend(settled);
                for (value, v) in metrics::mean_of(&pairs) {
                    m.values.push((format!("{id}.{value}"), v, Meaning::Change));
                }
            }
            MetricKind::Standing => {
                let measured = metrics::standing(&frames::load_all(&files)?)?;
                for (value, v) in metrics::mean_of(&measured) {
                    m.values.push((format!("{id}.{value}"), v, Meaning::Change));
                }
            }
            MetricKind::Log => {
                let prefix = metric
                    .prefix
                    .as_deref()
                    .ok_or("a log metric needs a prefix")?;
                let v = metrics::log_value(log, prefix, &metric.over).unwrap_or(f64::NAN);
                if v.is_nan() {
                    m.notes.push(format!("{id}: no line holds {prefix:?}"));
                }
                let meaning = if metric.report_only {
                    Meaning::Machine
                } else {
                    Meaning::Change
                };
                m.values.push((id, v, meaning));
            }
        }
    }
    if !keep {
        for file in used {
            let _ = virtual_fs::delete_path(&file);
        }
    }
    Ok(m)
}

/// The temporal metrics' event frames this run saw.
pub fn events(m: &Measured) -> f64 {
    m.values
        .iter()
        .filter(|(n, _, _)| n.ends_with(".events"))
        .map(|(_, v, _)| *v)
        .sum()
}

/// Runs a case, retaking it once a burst shows events (`retakes` times at
/// most), and measures it.
pub fn run_measured(
    ctx: &Context,
    all: &[Found],
    found: &Found,
    out: &Path,
    keep: bool,
    retakes: u32,
) -> Result<(Ran, Option<Measured>, Vec<String>)> {
    let mut notes = Vec::new();
    let mut left = retakes;
    loop {
        let ran = ctx.run(found, out)?;
        if ran.code != Some(0) {
            return Ok((ran, None, notes));
        }
        let m = measure(all, found, out, &ran.log, keep)?;
        if events(&m) > 0.0 && left > 0 {
            left -= 1;
            notes.push(format!(
                "retaken: a burst showed {} event frames (over 5% of the image changed at once)",
                events(&m)
            ));
            continue;
        }
        return Ok((ran, Some(m), notes));
    }
}

/// Judges a run against the case's stored values (`refs/<case>/`). With
/// `gpu_times` a GPU time (`*_ms`) above its band is a failure.
pub fn judge(
    found: &Found,
    out: &Path,
    ran: &Ran,
    m: Option<Measured>,
    mut notes: Vec<String>,
    gpu_times: bool,
) -> Result<Outcome> {
    let refs = found.refs();
    let stored: Option<Expect> = match virtual_fs::read_to_string(&refs.join("expect.toml")) {
        Ok(text) => Some(toml::from_str(&text).map_err(|e| format!("{}: {e}", refs.display()))?),
        Err(_) => None,
    };
    let mut rows = Vec::new();
    if let Some(m) = m {
        notes.extend(m.notes.iter().cloned());
        let mut values = m.values.clone();
        for (id, image) in &m.images {
            let path = refs.join(format!("{id}.png"));
            let Ok(reference) = frames::load_linear(&path) else {
                notes.push(format!("{id}: no stored image ({})", path.display()));
                continue;
            };
            for (value, v) in metrics::image(image, &reference)? {
                values.push((format!("{id}.{value}"), v, Meaning::Change));
            }
            frames::save_difference(image, &reference, &out.join(format!("difference_{id}.png")))?;
        }
        for (name, measured, meaning) in values {
            // Judged by what the value says today, not by what it was blessed as.
            let value = stored
                .as_ref()
                .and_then(|e| e.values.iter().find(|v| v.name == name))
                .map(|v| Value {
                    check: expect::check_for(&name, meaning),
                    ..v.clone()
                });
            let limit = limit_of(found, &name);
            let mut verdict = match &value {
                Some(v) => expect::judge(v, measured),
                // A reference's own images are blessed without a noise floor.
                None if meaning == Meaning::Machine || found.case.reference_only => Verdict::Report,
                None => Verdict::Fail,
            };
            if limit.is_some_and(|max| measured.is_nan() || measured > max) {
                verdict = Verdict::Fail;
            }
            if gpu_times && verdict == Verdict::Above && name.ends_with("_ms") {
                verdict = Verdict::Fail;
            }
            rows.push(Row {
                name,
                measured,
                stored: value,
                verdict,
                limit,
            });
        }
        if stored.is_none() {
            notes.push("no stored values: bless the case (`render_regress bless`)".into());
        }
    }
    Ok(Outcome {
        name: found.case.name.clone(),
        guards: found.case.guards.clone(),
        seconds: ran.seconds,
        code: ran.code,
        rows,
        notes,
    })
}

/// A designed bound on a value (`max` in the manifest), if any.
fn limit_of(found: &Found, name: &str) -> Option<f64> {
    let (id, value) = name.split_once('.').unwrap_or((name, ""));
    found
        .case
        .metrics
        .iter()
        .find(|m| m.id() == id)
        .and_then(|m| m.max.get(value).or_else(|| m.max.get(id)).copied())
}

/// The values some run of `runs` has past the case's bounds.
fn past_bounds(found: &Found, runs: &[Measured]) -> Vec<String> {
    let mut past = Vec::new();
    let first = runs.first().map_or(&[][..], |m| &m.values);
    for (k, (name, _, _)) in first.iter().enumerate() {
        let Some(max) = limit_of(found, name) else {
            continue;
        };
        let worst = runs
            .iter()
            .map(|m| m.values[k].1)
            .find(|v| v.is_nan() || *v > max);
        if let Some(worst) = worst {
            past.push(format!("{name} {worst:.4}, at most {max}"));
        }
    }
    past
}

/// Blesses `found` from `runs` measured runs of one build: the stored
/// images are the runs' mean, each value's noise the largest leave-one-out
/// deviation (`expect`).
pub fn bless(
    found: &Found,
    runs: &[Measured],
    build: &str,
    set_aside: Vec<String>,
) -> Result<Expect> {
    let past = past_bounds(found, runs);
    if !past.is_empty() {
        return Err(format!(
            "not blessed: past the case's own bounds ({}). A bound is what the case is for: \
             fix the build, or change the bound in `cases.toml` and say why",
            past.join("; ")
        )
        .into());
    }
    let refs = found.refs();
    virtual_fs::create_dir_all(&refs)?;
    let mut values: Vec<Value> = Vec::new();
    let first = runs.first().ok_or("no runs")?;
    for (k, (name, _, meaning)) in first.values.iter().enumerate() {
        let per_run: Vec<f64> = runs.iter().map(|m| m.values[k].1).collect();
        values.push(expect::from_runs(
            name,
            expect::check_for(name, *meaning),
            per_run,
        ));
    }
    for (k, (id, _)) in first.images.iter().enumerate() {
        let images: Vec<&Linear> = runs.iter().map(|m| &m.images[k].1).collect();
        let mean = frames::average(&images)?;
        frames::save16(&mean, &refs.join(format!("{id}.png")))?;
        if images.len() < 2 {
            continue;
        }
        // Each run against the mean of the others.
        let mut per_value: Vec<(String, Vec<f64>)> = Vec::new();
        for (i, image) in images.iter().enumerate() {
            let others: Vec<&Linear> = images
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, im)| *im)
                .collect();
            let against = frames::average(&others)?;
            for (j, (value, v)) in metrics::image(image, &against)?.into_iter().enumerate() {
                if i == 0 {
                    per_value.push((format!("{id}.{value}"), Vec::new()));
                }
                per_value[j].1.push(v);
            }
        }
        for (name, per_run) in per_value {
            values.push(expect::from_runs(
                &name,
                expect::check_for(&name, Meaning::Change),
                per_run,
            ));
        }
    }
    let expect = Expect {
        case: found.case.name.clone(),
        build: build.to_owned(),
        runs: runs.len() as u32,
        set_aside,
        values,
    };
    let text = format!(
        "# The render regression suite's stored values for this case (`render_regress bless`).\n\
         # tolerance = max({} x noise, the value's resolution); noise = the largest\n\
         # leave-one-out deviation over the bless runs; `report` values are this machine's only.\n{}",
        expect::K,
        toml::to_string_pretty(&expect).map_err(|e| format!("expect.toml: {e}"))?
    );
    virtual_fs::write_file(&refs.join("expect.toml"), text.as_bytes())?;
    Ok(expect)
}

/// A bless run that disagrees with the others, which a noise floor must not
/// take in (a fault that shows in some runs only, such as a disc on the
/// ground): each run's score is its smallest `tile_max` to another run, and a
/// run whose score is over `expect::K` times the median of the others' (and
/// over the value's resolution) is the outlier. A fault in one run of three
/// is far from both others, while two clean runs are near each other.
pub fn outlier(runs: &[Measured]) -> Result<Option<(usize, String)>> {
    if runs.len() < 3 {
        return Ok(None);
    }
    for k in 0..runs[0].images.len() {
        let id = &runs[0].images[k].0;
        let tile = |a: &Linear, b: &Linear| -> Result<f64> {
            Ok(metrics::image(a, b)?
                .into_iter()
                .find(|(n, _)| *n == "tile_max")
                .map_or(0.0, |(_, v)| v))
        };
        let mut scores = Vec::new();
        for (i, a) in runs.iter().enumerate() {
            let mut best = f64::INFINITY;
            for (j, b) in runs.iter().enumerate() {
                if i != j {
                    best = best.min(tile(&a.images[k].1, &b.images[k].1)?);
                }
            }
            scores.push(best);
        }
        for (i, score) in scores.iter().enumerate() {
            let mut others: Vec<f64> = scores
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i)
                .map(|(_, s)| *s)
                .collect();
            others.sort_by(f64::total_cmp);
            let median = others[others.len() / 2];
            let bound = (expect::K * median).max(expect::floor("tile_max", 0.0));
            if *score > bound {
                return Ok(Some((
                    i,
                    format!("{id}: its tile_max to the nearest other run {score:.4}, over {bound:.4} ({} x the others' median)", expect::K),
                )));
            }
        }
    }
    Ok(None)
}
