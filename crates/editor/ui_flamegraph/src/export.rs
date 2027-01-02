//! Exporting a recording: the function statistics as CSV, the whole trace as
//! a Chrome trace (`chrome://tracing`, Perfetto, Speedscope all open it).
//! Both stream from the recording, so any size exports in bounded memory.

// The real disk, not a project provider: see architecture/std-fs-allowed.txt.
#![allow(clippy::disallowed_methods)]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, BufWriter, Write};
use std::path::Path;

use profiling_store::{NameAgg, Progress, Recording};

fn csv_field(text: &str) -> String {
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text.to_string()
    }
}

fn ms(ns: u64) -> String {
    format!("{:.6}", ns as f64 / 1_000_000.0)
}

/// The statistics table by name (over every lane), sorted by total time.
pub fn stats_csv(recording: &Recording) -> io::Result<String> {
    let totals = recording
        .aggregate(0, u64::MAX, &Progress::default(), |_| true)?
        .unwrap_or_default();
    let mut by_name: BTreeMap<&str, NameAgg> = BTreeMap::new();
    for t in &totals {
        by_name
            .entry(recording.string(t.agg.name))
            .or_insert_with(|| NameAgg {
                name: t.agg.name,
                ..Default::default()
            })
            .merge(&t.agg);
    }
    let mut rows: Vec<(&str, NameAgg)> = by_name.into_iter().collect();
    rows.sort_by(|a, b| b.1.total_ns.cmp(&a.1.total_ns).then_with(|| a.0.cmp(b.0)));
    let mut out = String::from("Function,Calls,Total (ms),Self (ms),Avg (ms),Min (ms),Max (ms)\n");
    for (name, a) in rows {
        let _ = writeln!(
            out,
            "{},{},{},{},{},{},{}",
            csv_field(name),
            a.calls,
            ms(a.total_ns),
            ms(a.self_ns),
            ms(a.total_ns / a.calls.max(1)),
            ms(a.min_ns),
            ms(a.max_ns)
        );
    }
    Ok(out)
}

pub fn write_stats_csv(recording: &Recording, path: &Path) -> io::Result<()> {
    std::fs::write(path, stats_csv(recording)?)
}

fn json_string(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_string())
}

/// The trace in Chrome's trace event format: one complete ("X") event per
/// span, timestamps in microseconds from the start of the recording, one
/// track per lane, thread names, frame markers and lost-data instants.
pub fn chrome_trace(recording: &Recording, out: &mut impl Write) -> io::Result<()> {
    out.write_all(b"{\"displayTimeUnit\":\"ms\",\"traceEvents\":[")?;
    let mut first = true;
    let mut separator = |out: &mut dyn Write| -> io::Result<()> {
        if first {
            first = false;
            Ok(())
        } else {
            out.write_all(b",")
        }
    };
    // Trace viewers number threads; lanes are numbered here, so two logical
    // tracks of one thread stay apart.
    for (id, lane) in recording.lanes.iter().enumerate() {
        separator(out)?;
        write!(
            out,
            "{{\"name\":\"thread_name\",\"ph\":\"M\",\"pid\":{},\"tid\":{},\"args\":{{\"name\":{}}}}}",
            lane.process_id,
            id,
            json_string(&crate::view::layout::lane_title(recording, id as u32))
        )?;
    }
    let origin = recording.totals.t_min;
    let micros = |ns: u64| ns.saturating_sub(origin) as f64 / 1000.0;
    let mut failed = None;
    recording.for_each_span(0, u64::MAX, &Progress::default(), |_| true, |track, chunk, r| {
        if failed.is_some() {
            return;
        }
        let lane = recording.tracks[track as usize].lane;
        let result = separator(out).and_then(|()| {
            write!(
                out,
                "{{\"name\":{},\"cat\":\"span\",\"ph\":\"X\",\"ts\":{:.3},\"dur\":{:.3},\"pid\":{},\"tid\":{},\
                 \"args\":{{\"id\":{},\"parent\":{},\"location\":{},\"metadata\":{}}}}}",
                json_string(recording.string(r.name)),
                micros(r.start_ns),
                r.duration_ns as f64 / 1000.0,
                recording.lanes[lane as usize].process_id,
                lane,
                r.scope_id,
                r.parent_scope_id,
                json_string(recording.string(r.location)),
                json_string(chunk.metadata_of(r).unwrap_or("")),
            )
        });
        if let Err(e) = result {
            failed = Some(e);
        }
    })?;
    if let Some(e) = failed {
        return Err(e);
    }
    for stream in &recording.streams {
        let name = recording.string(stream.name);
        for (index, frame) in stream.frames.iter().enumerate() {
            separator(out)?;
            write!(
                out,
                "{{\"name\":{},\"cat\":\"frame\",\"ph\":\"i\",\"s\":\"g\",\"ts\":{:.3},\"pid\":{},\"tid\":0}}",
                json_string(&format!("{name} {index}")),
                micros(frame.start_ns),
                frame.process_id
            )?;
        }
    }
    for gap in &recording.gaps {
        separator(out)?;
        write!(
            out,
            "{{\"name\":{},\"cat\":\"lost\",\"ph\":\"i\",\"s\":\"g\",\"ts\":{:.3},\"pid\":{},\"tid\":0}}",
            json_string(&format!("lost {}: {}", gap.lost, recording.string(gap.what))),
            micros(gap.start_ns),
            gap.process_id
        )?;
    }
    out.write_all(b"]}")
}

pub fn write_chrome_trace(recording: &Recording, path: &Path) -> io::Result<()> {
    let mut out = BufWriter::new(std::fs::File::create(path)?);
    chrome_trace(recording, &mut out)?;
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;
    use profiling::ProfileEvent;
    use profiling_store::Writer;

    fn sample(path: &Path) {
        let mut writer = Writer::create(path).unwrap();
        for (id, parent, name, start, duration, depth) in [
            (2, Some(1), "physics, step", 1_500_000u64, 500_000u64, 1u32),
            (1, None, "update", 1_000_000, 2_000_000, 0),
        ] {
            writer.event(&ProfileEvent {
                scope_id: id,
                parent_scope_id: parent,
                name: name.into(),
                thread_id: 7,
                thread_name: Some("Main, \"render\"".into()),
                process_id: 1,
                parent_name: None,
                start_ns: start,
                duration_ns: duration,
                depth,
                location: None,
                metadata: None,
                track_name: None,
            });
        }
        writer.finish().unwrap();
    }

    #[test]
    fn csv_quotes_fields_and_reports_self_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.pprec");
        sample(&path);
        let csv = stats_csv(&Recording::open(&path).unwrap()).unwrap();
        let lines: Vec<&str> = csv.lines().collect();
        assert_eq!(
            lines[0],
            "Function,Calls,Total (ms),Self (ms),Avg (ms),Min (ms),Max (ms)"
        );
        assert_eq!(
            lines[1],
            "update,1,2.000000,1.500000,2.000000,2.000000,2.000000"
        );
        assert!(lines[2].starts_with("\"physics, step\",1,0.500000"));
    }

    #[test]
    fn chrome_trace_is_valid_json_with_relative_microseconds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("e.pprec");
        sample(&path);
        let mut out = Vec::new();
        chrome_trace(&Recording::open(&path).unwrap(), &mut out).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&out).expect("valid json");
        let events = value["traceEvents"].as_array().expect("events");
        let name = events.iter().find(|e| e["ph"] == "M").expect("thread name");
        assert_eq!(name["args"]["name"], "Main, \"render\"");
        let update = events.iter().find(|e| e["name"] == "update").expect("span");
        assert_eq!(update["ts"].as_f64(), Some(0.0));
        assert_eq!(update["dur"].as_f64(), Some(2000.0));
        let child = events
            .iter()
            .find(|e| e["name"] == "physics, step")
            .unwrap();
        assert_eq!(child["args"]["parent"], 1);
    }
}
