//! A flight's answer as lines a log can be read by.

use serde_json::Value;
use std::fmt::Write as _;

/// A flight's answer as lines of one number each, after its name and leg.
pub fn lines(name: &str, answer: &Value) -> Vec<String> {
    let mut lines = Vec::new();
    let resolution = &answer["resolution"];
    lines.push(format!(
        "[{name}] internal {} output {} upscaling {}",
        resolution["internal"], resolution["output"], resolution["upscaling"]
    ));
    lines.push(format!(
        "[{name}] fps_limit {} present_mode {}",
        answer["fps_limit"], answer["present_mode"]
    ));
    for reason in answer["suspect"].as_array().into_iter().flatten() {
        lines.push(format!(
            "[{name}] WARNING: suspect run, {}",
            reason.as_str().unwrap_or_default()
        ));
    }
    if answer["start"]["settled"] == false {
        lines.push(format!(
            "[{name}] WARNING: its first view never came to rest"
        ));
    }
    for (i, leg) in answer["legs"].as_array().into_iter().flatten().enumerate() {
        let at = format!("[{name}.{i}]");
        lines.push(format!("{at} fps {}", leg["fps"]));
        let scale = &leg["render_scale"];
        lines.push(format!("{at} render_scale_min {}", scale["min"]));
        lines.push(format!("{at} render_scale_max {}", scale["max"]));
        lines.push(format!("{at} compiling_frames {}", leg["compiling_frames"]));
        for (label, times) in [
            ("frame", &leg["interval_ms"]),
            ("cpu", &leg["cpu_ms"]),
            ("gpu", &leg["gpu_ms"]),
        ] {
            for value in ["mean", "p95", "max"] {
                lines.push(format!("{at} {label}_{value}_ms {}", times[value]));
            }
        }
        for pass in leg["gpu_passes"].as_array().into_iter().flatten() {
            lines.push(format!(
                "{at} pass {} {}",
                pass["pass"].as_str().unwrap_or_default(),
                pass["gpu_ms"]
            ));
        }
    }
    for (i, kept) in answer["captures"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
    {
        if kept["settled"] == false {
            lines.push(format!("[{name}] WARNING: capture {i} never came to rest"));
        }
    }
    spike_lines(name, &answer["spikes"], &mut lines);
    lines
}

/// The spikes written out, the longest first.
const SHOWN_SPIKES: usize = 20;

/// A flight's long frames: the longest, how many, and a line each for the
/// worst with their dearest GPU passes and CPU scopes.
fn spike_lines(name: &str, spikes: &Value, lines: &mut Vec<String>) {
    lines.push(format!("[{name}] longest_ms {}", spikes["longest_ms"]));
    lines.push(format!("[{name}] over_limit_frames {}", spikes["count"]));
    lines.push(format!("[{name}] limit_ms {}", spikes["limit_ms"]));
    if let Some(why) = spikes["scopes_missing"].as_str() {
        lines.push(format!("[{name}] WARNING: CPU scopes missing, {why}"));
    }
    let mut frames: Vec<&Value> = spikes["frames"].as_array().into_iter().flatten().collect();
    let interval = |frame: &Value| frame["interval_ms"].as_f64().unwrap_or_default();
    frames.sort_by(|a, b| interval(b).total_cmp(&interval(a)));
    for frame in frames.into_iter().take(SHOWN_SPIKES) {
        let mut line = format!("[{name}] spike");
        for key in [
            "frame",
            "seconds",
            "altitude",
            "interval_ms",
            "cpu_ms",
            "gpu_ms",
            "render_scale",
            "compiling",
            "picture",
        ] {
            let _ = write!(line, " {key} {}", frame[key]);
        }
        let _ = write!(line, " | passes {}", named(&frame["gpu_passes"], "ms", 3));
        let scopes: Vec<Value> = frame["threads"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|thread| {
                thread["scopes"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(move |scope| {
                        serde_json::json!({
                            "name": format!(
                                "{}/{}",
                                thread["thread"].as_str().unwrap_or_default(),
                                scope["name"].as_str().unwrap_or_default()
                            ),
                            "self_ms": scope["self_ms"],
                        })
                    })
            })
            .collect();
        let _ = write!(
            line,
            " | scopes {}",
            named(&Value::Array(scopes), "self_ms", 4)
        );
        lines.push(line);
    }
}

/// The `most` of `list` with the largest `time`, as `name ms, ...`.
fn named(list: &Value, time: &str, most: usize) -> String {
    let mut list: Vec<&Value> = list.as_array().into_iter().flatten().collect();
    let ms = |item: &Value| item[time].as_f64().unwrap_or_default();
    list.sort_by(|a, b| ms(b).total_cmp(&ms(a)));
    let named: Vec<String> = list
        .into_iter()
        .take(most)
        .map(|item| format!("{} {}", item["name"].as_str().unwrap_or_default(), ms(item)))
        .collect();
    if named.is_empty() {
        "none".into()
    } else {
        named.join(", ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_value_is_a_line_a_log_metric_can_find() {
        let spread = json!({ "mean": 10.5, "p50": 10.0, "p95": 14.0, "max": 30.0 });
        let answer = json!({
            "resolution": { "internal": [960, 540], "output": [1920, 1080], "upscaling": "performance" },
            "fps_limit": 60.0,
            "present_mode": "fifo",
            "suspect": ["capped: by a test"],
            "start": { "settled": true },
            "legs": [{ "fps": 95.2, "interval_ms": spread, "cpu_ms": spread, "gpu_ms": null,
                       "gpu_passes": [{ "pass": "Direct: temporal", "gpu_ms": 0.5 }],
                       "render_scale": { "min": 0.5, "max": 0.75 }, "compiling_frames": 0 }],
            "captures": [{ "settled": true }, { "settled": false }],
            "spikes": {
                "limit_ms": 16.7, "longest_ms": 30.0, "count": 2,
                "frames": [
                    { "frame": 3, "interval_ms": 20.0, "threads": null, "gpu_passes": [] },
                    { "frame": 7, "interval_ms": 30.0,
                      "gpu_passes": [{ "name": "shade", "ms": 9.0 }],
                      "threads": [{ "thread": "render",
                                    "scopes": [{ "name": "upload", "self_ms": 12.0 }] }] },
                ],
            },
        });
        let lines = lines("walk", &answer);
        assert!(lines.contains(&"[walk.0] fps 95.2".to_owned()), "{lines:?}");
        assert!(lines.contains(&"[walk.0] frame_p95_ms 14.0".to_owned()));
        assert!(lines.contains(&"[walk] fps_limit 60.0 present_mode \"fifo\"".to_owned()));
        assert!(lines.contains(&"[walk.0] render_scale_min 0.5".to_owned()));
        assert!(lines.contains(&"[walk.0] pass Direct: temporal 0.5".to_owned()));
        assert!(lines.contains(&"[walk] longest_ms 30.0".to_owned()));
        assert!(lines.contains(&"[walk] over_limit_frames 2".to_owned()));
        let spikes: Vec<&String> = lines.iter().filter(|l| l.contains(" spike ")).collect();
        assert_eq!(spikes.len(), 2);
        assert!(
            spikes[0].contains("frame 7 "),
            "the longest first: {spikes:?}"
        );
        assert!(
            spikes[0].ends_with("| passes shade 9 | scopes render/upload 12"),
            "{spikes:?}"
        );
        assert!(
            spikes[1].ends_with("| passes none | scopes none"),
            "{spikes:?}"
        );
        let warnings: Vec<&String> = lines.iter().filter(|l| l.contains("WARNING")).collect();
        assert_eq!(
            warnings,
            [
                "[walk] WARNING: suspect run, capped: by a test",
                "[walk] WARNING: capture 1 never came to rest"
            ]
        );
    }
}
