//! `show_performance`: how the engine's renderers are doing right now, from
//! what the render runtimes and their renderers already publish (the
//! viewport's Performance and Render Stats overlays read the same feeds). The
//! command line's `pulsar show performance` runs it.

use std::time::Duration;

use engine_backend::scene::lock::{self, SceneLockSite, SceneLockTotals};
use engine_backend::services::render_runtimes::{self, RuntimePerformance};
use pulsar_mcp::{Annotations, McpToolRegistration, ToolResult};
use serde_json::{Value, json};

const DEFAULT_WINDOW_MS: u64 = 500;
const MIN_WINDOW_MS: u64 = 50;
const MAX_WINDOW_MS: u64 = 5_000;

/// The measuring window the arguments ask for, or why they are wrong.
fn window(arguments: &str) -> Result<Duration, String> {
    let arguments: Value = if arguments.trim().is_empty() {
        json!({})
    } else {
        serde_json::from_str(arguments).map_err(|e| format!("the arguments are not JSON: {e}"))?
    };
    match arguments.get("window_ms") {
        None | Some(Value::Null) => Ok(Duration::from_millis(DEFAULT_WINDOW_MS)),
        Some(value) => {
            let ms = value
                .as_u64()
                .ok_or("`window_ms` must be a whole number of milliseconds")?;
            Ok(Duration::from_millis(
                ms.clamp(MIN_WINDOW_MS, MAX_WINDOW_MS),
            ))
        }
    }
}

/// A reading rounded for people: two decimals.
fn round(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// One row of the `runtimes` table: scalars only, units in the names, so the
/// result reads as a table and as JSON.
fn runtime_json(runtime: &RuntimePerformance) -> Value {
    json!({
        "id": runtime.id,
        "label": runtime.label,
        "state": runtime.state,
        "frames": runtime.frames,
        "fps": runtime.fps.map(round),
        "frame_ms": runtime.fps.filter(|fps| *fps > 0.0).map(|fps| round(1000.0 / fps)),
        "cpu_ms": runtime.mean_frame_cpu_ms.map(round),
        "cpu_ms_last": round(runtime.last_frame_cpu_ms),
        "gpu_ms": runtime.gpu_ms.map(round),
        "gpu_memory_mb": runtime.gpu_memory_bytes.map(|b| round(b as f64 / 1_048_576.0)),
        "internal_width": runtime.resolution.map(|r| r.internal[0]),
        "internal_height": runtime.resolution.map(|r| r.internal[1]),
        "output_width": runtime.resolution.map(|r| r.output[0]),
        "output_height": runtime.resolution.map(|r| r.output[1]),
        "upscaling": runtime.resolution.map(|r| r.upscaling),
    })
}

/// How many call sites of the scene lock are listed.
const LOCK_SITES: usize = 10;

/// What the shared scenes' locks did over the window: the totals, and the call
/// sites that waited or held a scene exclusively, the costliest first.
struct SceneLocks {
    totals: SceneLockTotals,
    sites: Vec<SceneLockSite>,
}

impl SceneLocks {
    /// What happened between an earlier reading of [`lock::totals`] and
    /// [`lock::sites`] and now.
    fn since(totals: &SceneLockTotals, sites: &[SceneLockSite]) -> Self {
        let mut sites: Vec<SceneLockSite> = lock::sites()
            .into_iter()
            .map(|now| {
                sites
                    .iter()
                    .find(|was| (was.file, was.line, was.write) == (now.file, now.line, now.write))
                    .map_or_else(|| now.clone(), |was| now.since(was))
            })
            .filter(|site| site.waits > 0 || site.holds > 0)
            .collect();
        sites.sort_by_key(|site| std::cmp::Reverse(site.wait + site.hold));
        sites.truncate(LOCK_SITES);
        Self {
            totals: lock::totals().since(totals),
            sites,
        }
    }

    fn json(&self) -> (Value, Vec<Value>) {
        let ms = |duration: Duration| round(duration.as_secs_f64() * 1000.0);
        let totals = &self.totals;
        let summary = json!({
            "reads": totals.reads,
            "writes": totals.writes,
            "read_waits": totals.read_waits,
            "write_waits": totals.write_waits,
            "read_wait_ms": ms(totals.read_wait),
            "write_wait_ms": ms(totals.write_wait),
            "write_hold_ms": ms(totals.write_hold),
        });
        let sites = self
            .sites
            .iter()
            .map(|site| {
                json!({
                    "site": format!("{}:{}", site.file, site.line),
                    "access": if site.write { "write" } else { "read" },
                    "waits": site.waits,
                    "wait_ms": ms(site.wait),
                    "longest_wait_ms": ms(site.longest_wait),
                    "holds": site.holds,
                    "hold_ms": ms(site.hold),
                    "longest_hold_ms": ms(site.longest_hold),
                    "blocked_by": site.blocked_by,
                })
            })
            .collect();
        (summary, sites)
    }

    fn text(&self) -> String {
        let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
        let totals = &self.totals;
        let mut text = format!(
            "Scene lock, all scenes over the window\n  reads {} ({} waited {:.2} ms), writes {} ({} waited {:.2} ms), held exclusively {:.2} ms\n",
            totals.reads,
            totals.read_waits,
            ms(totals.read_wait),
            totals.writes,
            totals.write_waits,
            ms(totals.write_wait),
            ms(totals.write_hold),
        );
        for site in &self.sites {
            text.push_str(&format!(
                "  {} {}:{}  waits {} ({:.2} ms), holds {} ({:.2} ms){}\n",
                if site.write { "write" } else { "read " },
                site.file,
                site.line,
                site.waits,
                ms(site.wait),
                site.holds,
                ms(site.hold),
                site.blocked_by
                    .as_deref()
                    .map_or_else(String::new, |by| format!(", blocked by {by}")),
            ));
        }
        text
    }
}

/// The whole result: `runtimes`, one row each; `passes`, one row per runtime
/// and timed render pass; `stats`, one row per runtime and
/// counted stat; `warnings`, one row per render-graph warning;
/// `scene_lock` and `scene_lock_sites`, the shared scenes' locks.
fn report(window: Duration, runtimes: &[RuntimePerformance], locks: &SceneLocks) -> Value {
    let (scene_lock, scene_lock_sites) = locks.json();
    let stats: Vec<Value> = runtimes
        .iter()
        .flat_map(|runtime| {
            runtime.stats.iter().map(move |(stat, value)| {
                json!({ "runtime": runtime.label, "stat": stat, "value": value })
            })
        })
        .collect();
    let passes: Vec<Value> = runtimes
        .iter()
        .flat_map(|runtime| {
            runtime.passes.iter().map(move |(pass, ms)| {
                json!({ "runtime": runtime.label, "pass": pass, "gpu_ms": round(*ms) })
            })
        })
        .collect();
    let warnings: Vec<Value> = runtimes
        .iter()
        .flat_map(|runtime| {
            runtime
                .warnings
                .iter()
                .map(move |warning| json!({ "runtime": runtime.label, "warning": warning }))
        })
        .collect();
    json!({
        "window_ms": window.as_millis() as u64,
        "runtimes": runtimes.iter().map(runtime_json).collect::<Vec<_>>(),
        "passes": passes,
        "stats": stats,
        "warnings": warnings,
        "scene_lock": scene_lock,
        "scene_lock_sites": scene_lock_sites,
    })
}

fn line(runtime: &RuntimePerformance) -> String {
    let number = |value: Option<f64>, unit: &str| {
        value.map_or_else(|| "n/a".to_owned(), |v| format!("{v:.2}{unit}"))
    };
    let frame_ms = runtime.fps.filter(|fps| *fps > 0.0).map(|fps| 1000.0 / fps);
    let mut text = format!(
        "{} (#{}, {})\n  fps          {}\n  frame time   {}\n  cpu per frame {} mean, {:.2} ms last\n  gpu          {}\n  frames drawn {}\n",
        runtime.label,
        runtime.id,
        runtime.state,
        number(runtime.fps, ""),
        number(frame_ms, " ms"),
        number(runtime.mean_frame_cpu_ms, " ms"),
        runtime.last_frame_cpu_ms,
        number(runtime.gpu_ms, " ms"),
        runtime.frames,
    );
    if let Some(bytes) = runtime.gpu_memory_bytes {
        text.push_str(&format!(
            "  gpu memory   {:.0} MB\n",
            bytes as f64 / 1_048_576.0
        ));
    }
    if let Some(resolution) = runtime.resolution {
        let ([width, height], [out_width, out_height]) = (resolution.internal, resolution.output);
        text.push_str(&format!(
            "  resolution   {width}x{height} drawn, {out_width}x{out_height} output, upscaling {}\n",
            resolution.upscaling
        ));
    }
    for (name, ms) in &runtime.passes {
        text.push_str(&format!(
            "  pass {name:<34}{ms:.2} ms
"
        ));
    }
    for (name, value) in &runtime.stats {
        text.push_str(&format!("  {name:<22}{value}\n"));
    }
    for warning in &runtime.warnings {
        text.push_str(&format!("  warning: {warning}\n"));
    }
    text
}

fn show_performance(arguments: &str) -> ToolResult {
    let window = match window(arguments) {
        Ok(window) => window,
        Err(message) => return ToolResult::error(message),
    };
    let (totals, sites) = (lock::totals(), lock::sites());
    let runtimes = render_runtimes::global().performance(window);
    let locks = SceneLocks::since(&totals, &sites);
    let json = report(window, &runtimes, &locks);
    let mut text = if runtimes.is_empty() {
        "No render runtime exists (no viewport or game renderer is open).\n".to_owned()
    } else {
        format!(
            "Rates are measured over {} ms; n/a means the renderer does not report it.\n\n{}",
            window.as_millis(),
            runtimes.iter().map(line).collect::<Vec<_>>().join("\n")
        )
    };
    text.push('\n');
    text.push_str(&locks.text());
    let mut result = ToolResult::text(text);
    result.structured = Some(json.to_string());
    result
}

pulsar_plugins::inventory::submit! {
    McpToolRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "show_performance",
        title: "Show performance",
        description: "Frame rate, frame time, CPU time per frame, GPU time (total and per render pass) and the renderer's named frame statistics (draw calls, vertices, instances and whatever a pass counts) for every render runtime the engine runs (the level viewports, a game preview). Also the shared scene lock over the same window: acquisitions, waits, exclusive hold time and the call sites responsible. Rates are measured over a short window of real frames, so the call takes about that long. A value the renderer does not report (no GPU timestamps, no allocator report) is null, never zero. With no runtime it says so.",
        input_schema: r#"{"type":"object","properties":{"window_ms":{"type":"integer","description":"How long to measure, in milliseconds. Default 500, clamped to 50..5000.","minimum":50,"maximum":5000}}}"#,
        annotations: Annotations::READ_ONLY,
        call: show_performance,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::subsystems::render::DrawnResolution;

    #[test]
    fn window_defaults_and_clamps() {
        assert_eq!(window("{}").unwrap(), Duration::from_millis(500));
        assert_eq!(window("").unwrap(), Duration::from_millis(500));
        assert_eq!(
            window(r#"{"window_ms":1}"#).unwrap(),
            Duration::from_millis(50)
        );
        assert_eq!(
            window(r#"{"window_ms":999999}"#).unwrap(),
            Duration::from_millis(5000)
        );
        assert!(window(r#"{"window_ms":"x"}"#).is_err());
    }

    #[test]
    fn unreported_values_print_as_n_a() {
        let runtime = RuntimePerformance {
            id: 3,
            label: "Level viewport".into(),
            state: "Running".into(),
            frames: 10,
            last_frame_cpu_ms: 1.5,
            fps: None,
            mean_frame_cpu_ms: None,
            gpu_ms: None,
            gpu_memory_bytes: None,
            resolution: Some(DrawnResolution {
                internal: [1440, 810],
                output: [1920, 1080],
                upscaling: "quality",
            }),
            passes: vec![("GBuffer".into(), 1.25)],
            stats: vec![("draw_calls".into(), 42)],
            warnings: Vec::new(),
        };
        let text = line(&runtime);
        assert!(text.contains("fps          n/a"), "{text}");
        assert!(text.contains("draw_calls"), "{text}");
        assert!(text.contains("pass GBuffer"), "{text}");
        assert!(
            text.contains("1440x810 drawn, 1920x1080 output, upscaling quality"),
            "{text}"
        );
        assert_eq!(runtime_json(&runtime)["internal_width"], 1440);
        assert_eq!(runtime_json(&runtime)["upscaling"], "quality");
        assert!(runtime_json(&runtime)["gpu_ms"].is_null());
        let locks = SceneLocks {
            totals: SceneLockTotals::default(),
            sites: Vec::new(),
        };
        let all = report(Duration::from_millis(500), &[runtime], &locks);
        assert_eq!(all["stats"][0]["stat"], "draw_calls");
        assert_eq!(all["stats"][0]["runtime"], "Level viewport");
        assert_eq!(all["runtimes"][0]["cpu_ms_last"], 1.5);
    }

    #[test]
    fn registered_and_reads_only() {
        let found = pulsar_plugins::registered::<McpToolRegistration>()
            .find(|tool| tool.name == "show_performance")
            .expect("show_performance is registered");
        assert!(found.annotations.read_only);
        let result = (found.call)(r#"{"window_ms":50}"#);
        assert!(!result.is_error);
    }
}
