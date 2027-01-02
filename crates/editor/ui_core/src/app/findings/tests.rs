use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{AppContext as _, TestAppContext};

use super::wake::{follow, Signals};
use super::*;

/// Whether `announce` wakes `signals`. Anything queued before is dropped.
#[track_caller]
fn wakes(signals: &mut Signals, what: &str, announce: impl FnOnce()) {
    signals.drain();
    announce();
    assert!(signals.queued(), "{what} wakes the collector");
}

#[test]
fn the_task_list_wakes_when_a_task_is_queued() {
    wakes(&mut task_signals(), "a task", || {
        editor_task_queue::TaskQueue::new().submit(
            editor_task_queue::TaskDescription::new(
                "A test task",
                "test",
                editor_task_queue::TaskDuration::Short,
            ),
            |_| Ok(()),
        );
    });
}

#[test]
fn crash_reports_wake_when_the_record_starts() {
    let appdata = tempfile::tempdir().unwrap();
    let log = appdata.path().join("run.log");
    std::fs::write(&log, "").unwrap();
    wakes(&mut crash_signals(), "the reports of earlier runs", || {
        engine_fs::crash_reports::start(
            appdata.path(),
            engine_fs::crash_reports::Run {
                stamp: "test".into(),
                version: "1".into(),
                log,
            },
        );
    });
    engine_fs::crash_reports::finish();
}

#[test]
fn the_streaming_findings_wake_on_the_detail_bias() {
    wakes(&mut streaming_signals(), "the bias", || {
        helio_textures::texture_detail::set_detail_bias(1);
    });
    helio_textures::texture_detail::set_detail_bias(0);
}

#[test]
fn the_plugin_findings_wake_on_the_plugin_set_a_load_and_what_is_allowed() {
    let project = tempfile::tempdir().unwrap();
    let mut signals = plugins_signals();
    wakes(&mut signals, "the plugin set", pulsar_plugins::deactivate);
    wakes(&mut signals, "a plugin that loads", || {
        pulsar_project::local_plugins::editor::set_status(
            project.path(),
            "a",
            "extensions/a",
            pulsar_project::local_plugins::editor::LoadState::NeedsBuild,
        );
    });
    let trust = pulsar_project_trust::ProjectTrust::at(project.path().join("trust.json"));
    wakes(&mut signals, "what is allowed", || {
        trust.allow(project.path()).unwrap();
    });
    wakes(&mut package_signals(), "what is allowed", || {
        trust.revoke(project.path()).unwrap();
    });
}

#[test]
fn the_project_collectors_wake_when_the_project_or_one_of_its_files_changes() {
    // It opens a project, which the chat tests must not see change under them.
    let _globals = crate::app::engine_globals();
    engine_state::EngineContext::new().set_global();
    let project = tempfile::tempdir().unwrap();
    let path = project.path().to_string_lossy().into_owned();
    let mut all = [
        device_signals(),
        streaming_signals(),
        plugins_signals(),
        settings_file_signals(),
        package_signals(),
        registered_signals(None),
    ];
    for signals in &mut all {
        signals.drain();
    }
    engine_state::set_project_path(path);
    for signals in &mut all {
        assert!(signals.queued(), "the open project");
        signals.drain();
    }
    let [_, _, plugins, settings, packages, registered] = &mut all;
    for signals in [plugins, settings, packages, registered] {
        signals.drain();
        engine_fs::events::emit(
            project.path().join("Pulsar.toml"),
            engine_fs::events::FsChangeKind::Modified,
        );
        let woke = smol::block_on(smol::future::or(
            async {
                signals.changed().await;
                true
            },
            async {
                smol::Timer::after(Duration::from_secs(5)).await;
                false
            },
        ));
        assert!(woke, "a file of the project");
    }
}

#[gpui::test]
fn a_collector_reads_again_after_a_wake_or_its_own_time(cx: &mut TestAppContext) {
    struct Host;
    let waker: Arc<Mutex<Option<Box<dyn Fn()>>>> = Default::default();
    let readings = Arc::new(AtomicUsize::new(0));
    let (kept, counted) = (waker.clone(), readings.clone());
    let burst = Duration::from_millis(100);
    let _host = cx.new(|cx| {
        follow(
            cx,
            move |held| {
                held.unwrap_or_else(|| {
                    let signals = Signals::new();
                    *kept.lock().unwrap() = Some(Box::new(signals.waker()));
                    signals
                })
            },
            burst,
            counted,
            |readings| {
                // The second reading asks to be run again by itself.
                let reading = readings.fetch_add(1, Ordering::SeqCst) + 1;
                (reading == 2).then_some(Duration::from_secs(5))
            },
        );
        Host
    });
    let wake = || (waker.lock().unwrap().as_ref().unwrap())();
    let pass = |cx: &mut TestAppContext, time| {
        cx.executor().advance_clock(time);
        cx.run_until_parked();
        readings.load(Ordering::SeqCst)
    };
    assert_eq!(pass(cx, Duration::ZERO), 1, "at once");
    assert_eq!(pass(cx, Duration::from_secs(60)), 1, "nothing to tell");
    wake();
    wake();
    cx.run_until_parked();
    wake();
    assert_eq!(pass(cx, burst), 2, "one reading for a burst");
    assert_eq!(pass(cx, Duration::from_secs(5)), 2, "the burst wait");
    assert_eq!(pass(cx, burst), 3, "its own time");
    assert_eq!(pass(cx, Duration::from_secs(60)), 3);
}
