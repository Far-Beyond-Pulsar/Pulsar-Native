//! A flight's numbers: the whole of them for `flight.json`, and the few an
//! answer carries.

use engine_backend::subsystems::render::camera_flight::{
    over_limit, FlightFrame, FlightPlan, FlightReport, FrameScopes,
};
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::{json, Value};

/// A pass whose mean is under this is left out of an answer, in
/// milliseconds; `flight.json` has every one.
const SHOWN_PASS_MS: f64 = 0.05;
/// The CPU phases and GPU passes a spike names, the dearest.
const SPIKE_PARTS: usize = 5;

fn round(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

fn camera(camera: &EditorCameraState) -> Value {
    json!({
        "position": camera.position,
        "yaw": camera.yaw,
        "pitch": camera.pitch,
    })
}

/// Mean, median, 95th percentile and largest of `values`; null of none.
fn spread(values: impl Iterator<Item = f32>) -> Value {
    let mut values: Vec<f64> = values.map(f64::from).collect();
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_by(f64::total_cmp);
    let rank = |share: f64| values[((values.len() - 1) as f64 * share).round() as usize];
    json!({
        "mean": round(values.iter().sum::<f64>() / values.len() as f64),
        "p50": round(rank(0.5)),
        "p95": round(rank(0.95)),
        "max": round(rank(1.0)),
    })
}

/// The names in `lists`, each once, in the order they first come.
fn names<'a>(lists: impl Iterator<Item = &'a [(&'static str, f32)]>) -> Vec<&'static str> {
    let mut names = Vec::new();
    for (name, _) in lists.flatten() {
        if !names.contains(name) {
            names.push(*name);
        }
    }
    names
}

fn value_of(list: &[(&'static str, f32)], name: &str) -> Option<f32> {
    list.iter().find(|(n, _)| *n == name).map(|(_, ms)| *ms)
}

/// Each pass's mean over the frames whose GPU times came back (a frame a
/// pass did not run in counts as none of its time), the dearest first.
fn passes(frames: &[FlightFrame]) -> Vec<Value> {
    let timed: Vec<&FlightFrame> = frames.iter().filter(|f| f.gpu_ms.is_some()).collect();
    let mut means: Vec<(&str, f64)> = names(timed.iter().map(|f| f.passes.as_slice()))
        .into_iter()
        .map(|name| {
            let sum: f64 = timed
                .iter()
                .filter_map(|f| value_of(&f.passes, name))
                .map(f64::from)
                .sum();
            (name, sum / timed.len() as f64)
        })
        .filter(|(_, mean)| *mean >= SHOWN_PASS_MS)
        .collect();
    means.sort_by(|a, b| b.1.total_cmp(&a.1));
    means
        .into_iter()
        .map(|(name, mean)| json!({ "pass": name, "gpu_ms": round(mean) }))
        .collect()
}

/// The least and largest render scale of `frames`; null of none.
fn render_scale(frames: &[FlightFrame]) -> Value {
    let scales = frames.iter().map(|f| f64::from(f.render_scale));
    scales
        .clone()
        .reduce(f64::min)
        .zip(scales.reduce(f64::max))
        .map_or(
            Value::Null,
            |(min, max)| json!({ "min": round(min), "max": round(max) }),
        )
}

fn compiling_frames(frames: &[FlightFrame]) -> usize {
    frames.iter().filter(|f| f.compiling).count()
}

/// Why the flight's times are not a measure of the build alone; empty when
/// nothing known got in their way.
/// The share of the processor other programs may use before a flight's times
/// are not to be trusted: more than one of eight processors kept busy.
const OTHER_CPU_LIMIT: f32 = 0.15;

fn suspect(report: &FlightReport) -> Vec<String> {
    let mut reasons = Vec::new();
    if let Some(limit) = report.fps_limit {
        reasons.push(format!(
            "capped: the viewport is limited to {limit} frames a second (viewport.max_fps)"
        ));
    }
    if let Some(hz) = report.paced_hz {
        reasons.push(format!(
            "paced: a game in Play draws one frame a tick, at most {hz:.0} a second (the \
             display's refresh), so no interval is shorter than that"
        ));
    }
    if let Some(share) = report.other_cpu.filter(|share| *share > OTHER_CPU_LIMIT) {
        reasons.push(format!(
            "contended: other programs used {:.0}% of the processor while the path was flown",
            share * 100.0
        ));
    }
    let compiling = compiling_frames(&report.frames);
    if compiling > 0 {
        reasons.push(format!(
            "compiling: shaders or pipelines were compiling in {compiling} of {} frames",
            report.frames.len()
        ));
    }
    reasons
}

/// The frames from `from` to `to` seconds as numbers.
fn leg(frames: &[FlightFrame], from: f64, to: f64) -> Value {
    let total: f64 = frames.iter().map(|f| f64::from(f.interval_ms)).sum();
    json!({
        "from_seconds": from,
        "to_seconds": to,
        "frames": frames.len(),
        "fps": (total > 0.0).then(|| round(frames.len() as f64 * 1000.0 / total)),
        "interval_ms": spread(frames.iter().map(|f| f.interval_ms)),
        "cpu_ms": spread(frames.iter().map(|f| f.cpu_ms)),
        "gpu_ms": spread(frames.iter().filter_map(|f| f.gpu_ms)),
        "gpu_passes": passes(frames),
        "render_scale": render_scale(frames),
        "compiling_frames": compiling_frames(frames),
    })
}

fn legs(plan: &FlightPlan, report: &FlightReport) -> Vec<Value> {
    let last = plan.keys.len().saturating_sub(2);
    plan.keys
        .windows(2)
        .enumerate()
        .map(|(i, pair)| {
            let (from, to) = (pair[0].seconds, pair[1].seconds);
            let begin = report.frames.partition_point(|f| f.seconds < from);
            let end = if i == last {
                report.frames.len()
            } else {
                report.frames.partition_point(|f| f.seconds < to)
            };
            leg(&report.frames[begin..end], from, to)
        })
        .collect()
}

fn resolution(report: &FlightReport) -> Value {
    report.resolution.map_or(
        Value::Null,
        |r| json!({ "internal": r.internal, "output": r.output, "upscaling": r.upscaling }),
    )
}

fn captures(report: &FlightReport) -> Vec<Value> {
    report
        .captures
        .iter()
        .map(|kept| {
            let frame = &report.frames[kept.frame];
            json!({
                "frame": kept.frame,
                "seconds": round(frame.seconds),
                "altitude": frame.altitude.map(round),
                "settled": kept.settled,
                "settle_ms": round(f64::from(kept.settle_ms)),
            })
        })
        .collect()
}

/// What the times were measured on: the same flight on other hardware, on
/// another driver or in another build is a different number.
fn environment(report: &FlightReport) -> Value {
    let gpu = report.gpu.as_ref();
    json!({
        "gpu": gpu.map(|g| g.name.as_str()),
        "backend": gpu.map(|g| g.backend.as_str()),
        "driver": gpu.map(|g| g.driver.as_str()),
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "build": if cfg!(debug_assertions) { "debug" } else { "release" },
        // The renderer makes no frames of its own.
        "frame_generation": "none",
    })
}

/// The dearest of `list`.
fn dearest(list: &[(&'static str, f32)]) -> Vec<Value> {
    let mut list = list.to_vec();
    list.sort_by(|a, b| b.1.total_cmp(&a.1));
    list.iter()
        .take(SPIKE_PARTS)
        .map(|(name, ms)| json!({ "name": name, "ms": round(f64::from(*ms)) }))
        .collect()
}

fn scopes(scopes: &FrameScopes) -> Value {
    scopes
        .threads
        .iter()
        .map(|thread| {
            let scopes: Vec<Value> = thread
                .scopes
                .iter()
                .map(|scope| {
                    json!({
                        "name": scope.name,
                        "self_ms": round(f64::from(scope.self_ms)),
                        "total_ms": round(f64::from(scope.total_ms)),
                        "count": scope.count,
                    })
                })
                .collect();
            json!({ "thread": thread.thread, "scopes": scopes })
        })
        .collect()
}

/// Every frame over the plan's limit, and what was going on in it.
fn spikes(plan: &FlightPlan, report: &FlightReport) -> Value {
    let longest = report
        .frames
        .iter()
        .map(|f| f64::from(f.interval_ms))
        .fold(0.0, f64::max);
    let frames: Vec<Value> = over_limit(report.frames.iter().map(|f| f.interval_ms), plan.limit_ms)
        .into_iter()
        .map(|at| {
            let frame = &report.frames[at];
            let seen = report.scopes.iter().find(|s| s.frame == at);
            json!({
                "frame": at,
                "seconds": round(frame.seconds),
                "altitude": frame.altitude.map(round),
                "interval_ms": round(f64::from(frame.interval_ms)),
                "cpu_ms": round(f64::from(frame.cpu_ms)),
                "gpu_ms": frame.gpu_ms.map(|ms| round(f64::from(ms))),
                "render_scale": round(f64::from(frame.render_scale)),
                "compiling": frame.compiling,
                "picture": frame.picture,
                "cpu_phases": dearest(&frame.phases),
                "gpu_passes": dearest(&frame.passes),
                "threads": seen.map(scopes),
                "scopes_dropped": seen.map(|s| s.dropped),
            })
        })
        .collect();
    json!({
        "limit_ms": round(f64::from(plan.limit_ms)),
        "longest_ms": round(longest),
        "count": frames.len(),
        "of_frames": report.frames.len(),
        "scopes_missing": report.scopes_missing,
        "frames": frames,
    })
}

/// The answer to the call.
pub(super) fn summary(plan: &FlightPlan, report: &FlightReport) -> Value {
    json!({
        "environment": environment(report),
        "resolution": resolution(report),
        "fps_limit": report.fps_limit,
        "paced_hz": report.paced_hz,
        "other_cpu": report.other_cpu.map(|share| round(f64::from(share))),
        "present_mode": report.present_mode,
        "suspect": suspect(report),
        "start": { "settled": report.start_settled, "ms": round(f64::from(report.start_ms)) },
        "legs": legs(plan, report),
        "captures": captures(report),
        "spikes": spikes(plan, report),
    })
}

/// `flight.json`: [`summary`] with the path, and every frame. A frame's
/// `gpu_passes` and `cpu_phases` hold a number for each name in the lists of
/// the same name at the top.
pub(super) fn document(plan: &FlightPlan, report: &FlightReport) -> Value {
    let gpu_passes = names(report.frames.iter().map(|f| f.passes.as_slice()));
    let cpu_phases = names(report.frames.iter().map(|f| f.phases.as_slice()));
    let row = |list: &[(&'static str, f32)], names: &[&'static str]| -> Vec<Value> {
        names
            .iter()
            .map(|name| json!(value_of(list, name).map(|ms| round(f64::from(ms)))))
            .collect()
    };
    let mut document = summary(plan, report);
    document["keys"] = plan
        .keys
        .iter()
        .map(|key| json!({ "seconds": key.seconds, "camera": camera(&key.camera) }))
        .collect();
    document["step_seconds"] = json!(plan.step);
    document["animate"] = json!(plan.animate);
    document["gpu_passes"] = json!(gpu_passes);
    document["cpu_phases"] = json!(cpu_phases);
    document["frames"] = report
        .frames
        .iter()
        .map(|frame| {
            json!({
                "seconds": round(frame.seconds),
                "camera": camera(&frame.camera),
                "altitude": frame.altitude.map(round),
                "interval_ms": round(f64::from(frame.interval_ms)),
                "cpu_ms": round(f64::from(frame.cpu_ms)),
                "gpu_ms": frame.gpu_ms.map(|ms| round(f64::from(ms))),
                "cpu_phases": row(&frame.phases, &cpu_phases),
                "gpu_passes": row(&frame.passes, &gpu_passes),
                "render_scale": round(f64::from(frame.render_scale)),
                "compiling": frame.compiling,
                "picture": frame.picture,
            })
        })
        .collect();
    document
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::subsystems::render::camera_flight::FlightKey;

    fn frame(seconds: f64, interval_ms: f32, passes: &[(&'static str, f32)]) -> FlightFrame {
        FlightFrame {
            seconds,
            camera: EditorCameraState::default(),
            altitude: None,
            interval_ms,
            cpu_ms: 1.0,
            phases: vec![("render", 1.0)],
            gpu_ms: (!passes.is_empty()).then(|| passes.iter().map(|p| p.1).sum()),
            passes: passes.to_vec(),
            render_scale: 1.0,
            compiling: false,
            picture: false,
        }
    }

    fn flown() -> (FlightPlan, FlightReport) {
        let key = |seconds| FlightKey {
            seconds,
            camera: EditorCameraState::default(),
        };
        let plan = FlightPlan {
            keys: vec![key(0.0), key(1.0), key(2.0)],
            captures: Vec::new(),
            step: None,
            animate: false,
            settle_limit: std::time::Duration::ZERO,
            limit_ms: 16.7,
        };
        let report = FlightReport {
            frames: vec![
                frame(0.0, 10.0, &[("shade", 4.0), ("tiny", 0.01)]),
                frame(0.5, 30.0, &[("shade", 2.0), ("shadow", 4.0)]),
                frame(1.0, 20.0, &[]),
                frame(2.0, 20.0, &[("shadow", 1.0)]),
            ],
            ..Default::default()
        };
        (plan, report)
    }

    #[test]
    fn a_leg_has_its_own_frames_and_a_pass_its_mean_over_those_timed() {
        let (plan, report) = flown();
        let answer = summary(&plan, &report);
        let legs = answer["legs"].as_array().unwrap();
        assert_eq!(legs.len(), 2);
        assert_eq!(legs[0]["frames"], 2);
        assert_eq!(legs[0]["fps"], 50.0);
        assert_eq!(legs[0]["interval_ms"]["max"], 30.0);
        assert_eq!(
            legs[0]["gpu_passes"],
            json!([
                { "pass": "shade", "gpu_ms": 3.0 },
                { "pass": "shadow", "gpu_ms": 2.0 },
            ])
        );
        // The last leg has the path's last frame; one without GPU times is
        // not counted as a fast one.
        assert_eq!(legs[1]["frames"], 2);
        assert_eq!(legs[1]["gpu_ms"]["mean"], 1.0);
    }

    #[test]
    fn a_result_says_what_it_was_measured_on() {
        let (plan, mut report) = flown();
        assert_eq!(summary(&plan, &report)["environment"]["gpu"], Value::Null);
        report.gpu = Some(engine_fs::crash_reports::Gpu::new(
            "a card", "Vulkan", "radv", "25.1",
        ));
        let environment = &summary(&plan, &report)["environment"];
        assert_eq!(environment["gpu"], "a card");
        assert_eq!(environment["backend"], "Vulkan");
        assert_eq!(environment["os"], std::env::consts::OS);
    }

    #[test]
    fn a_flight_beside_a_busy_program_is_suspect() {
        let (plan, mut report) = flown();
        report.other_cpu = Some(0.1);
        assert_eq!(summary(&plan, &report)["suspect"], json!([]));
        report.other_cpu = Some(0.4);
        let said = summary(&plan, &report)["suspect"][0].to_string();
        assert!(said.contains("contended") && said.contains("40%"), "{said}");
    }

    #[test]
    fn a_capped_or_compiling_flight_is_suspect() {
        let (plan, mut report) = flown();
        assert_eq!(summary(&plan, &report)["suspect"], json!([]));
        report.fps_limit = Some(60.0);
        report.present_mode = Some("fifo".into());
        report.frames[1].compiling = true;
        report.frames[1].render_scale = 0.5;
        let document = document(&plan, &report);
        assert_eq!(document["fps_limit"], 60.0);
        assert_eq!(document["present_mode"], "fifo");
        let suspect = document["suspect"].as_array().unwrap();
        assert_eq!(suspect.len(), 2, "{suspect:?}");
        assert!(suspect[0].as_str().unwrap().starts_with("capped:"));
        assert!(suspect[1].as_str().unwrap().contains("in 1 of 4 frames"));
        assert_eq!(
            document["legs"][0]["render_scale"],
            json!({ "min": 0.5, "max": 1.0 })
        );
        assert_eq!(document["legs"][0]["compiling_frames"], 1);
        assert_eq!(document["legs"][1]["compiling_frames"], 0);
        assert_eq!(document["frames"][1]["render_scale"], 0.5);
        assert_eq!(document["frames"][1]["compiling"], true);
    }

    #[test]
    fn every_frame_over_the_limit_is_a_spike_with_what_it_did() {
        use engine_backend::subsystems::render::camera_flight::{ScopeTime, ThreadScopes};
        let (plan, mut report) = flown();
        report.frames[3].picture = true;
        report.scopes = vec![FrameScopes {
            frame: 1,
            threads: vec![ThreadScopes {
                thread: "render".into(),
                scopes: vec![ScopeTime {
                    name: "upload".into(),
                    self_ms: 20.0,
                    total_ms: 21.0,
                    count: 2,
                }],
            }],
            dropped: 0,
        }];
        let spikes = &summary(&plan, &report)["spikes"];
        assert_eq!(spikes["limit_ms"], 16.7);
        assert_eq!(spikes["longest_ms"], 30.0);
        assert_eq!(spikes["count"], 3);
        let frames = spikes["frames"].as_array().unwrap();
        assert_eq!(frames[0]["frame"], 1);
        assert_eq!(frames[0]["gpu_passes"][0]["name"], "shadow");
        assert_eq!(frames[0]["threads"][0]["scopes"][0]["name"], "upload");
        assert_eq!(frames[1]["threads"], Value::Null);
        assert_eq!(frames[2]["picture"], true);
    }

    #[test]
    fn the_document_lines_each_frames_times_up_with_the_names() {
        let (plan, report) = flown();
        let document = document(&plan, &report);
        assert_eq!(document["gpu_passes"], json!(["shade", "tiny", "shadow"]));
        assert_eq!(document["frames"][1]["gpu_passes"], json!([2.0, null, 4.0]));
        assert_eq!(document["frames"][2]["gpu_ms"], Value::Null);
        assert_eq!(document["frames"].as_array().unwrap().len(), 4);
    }
}
