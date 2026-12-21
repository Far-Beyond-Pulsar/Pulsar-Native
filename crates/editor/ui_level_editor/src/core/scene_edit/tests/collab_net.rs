//! The net thread for real: two sessions on their own threads over loopback
//! TCP, and the latency and jitter of a 60 Hz drag as the other editor sees it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{new_scene, ObjectType, SceneWorldExt};
use parking_lot::RwLock;

use super::super::collab::LiveScene;
use super::super::{objects, SceneObjectData};
use crate::core::collab::{capture_ids, LevelCollab};

fn live() -> LiveScene {
    LiveScene::new(Arc::new(RwLock::new(new_scene())))
}

fn object(name: &str) -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: name.to_string(),
        object_type: ObjectType::Empty,
        transform: Default::default(),
        visible: true,
        locked: false,
        parent: None,
        children: Vec::new(),
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    }
}

fn x_of(s: &LiveScene, id: &str) -> f64 {
    s.with_world(|w| {
        objects::get_object(w, id)
            .map(|o| o.transform.position[0])
            .unwrap_or(f64::NAN)
    })
}

fn wait_for(what: &str, limit: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("timed out waiting for {what}");
}

struct Threaded {
    host_scene: LiveScene,
    guest_scene: LiveScene,
    host: LevelCollab,
    guest: LevelCollab,
    id: String,
}

fn threaded() -> Threaded {
    let host_scene = live();
    let mut id = String::new();
    host_scene.with_world_mut(|w| id = objects::add_object(w, object("cube"), None));
    let wire = crate::core::collab::listen_tcp("127.0.0.1:0", 4).unwrap();
    let addr = wire.local_addr().unwrap().to_string();
    let mut host = LevelCollab::host(host_scene.clone(), "maps/net.level", "tok", Box::new(wire));
    let guest_scene = live();
    let cw = crate::core::collab::connect_tcp(&addr, Duration::from_secs(2)).unwrap();
    let mut guest = LevelCollab::join(
        guest_scene.clone(),
        "maps/net.level",
        "g",
        "tok",
        Box::new(cw),
    );
    host.spawn().unwrap();
    guest.spawn().unwrap();
    wait_for("the guest to go live", Duration::from_secs(10), || {
        guest.is_live()
    });
    wait_for("the level to arrive", Duration::from_secs(10), || {
        guest_scene.with_world(|w| w.entity_for(&id).is_some())
    });
    Threaded {
        host_scene,
        guest_scene,
        host,
        guest,
        id,
    }
}

#[test]
fn sessions_on_their_own_threads_converge_over_loopback_tcp() {
    let mut t = threaded();
    // A recorded edit, then one nobody recorded, both ways.
    let ids = vec![t.id.clone()];
    let before = t.guest_scene.with_world(|w| capture_ids(w, &ids));
    let i = t.id.clone();
    t.guest_scene.with_world_mut(|w| {
        objects::set_name(w, &i, "from the guest".into());
    });
    let after = t.guest_scene.with_world(|w| capture_ids(w, &ids));
    t.guest.record(&before, &after).unwrap();
    let hs = t.host_scene.clone();
    let id = t.id.clone();
    wait_for(
        "the host to see the guest's edit",
        Duration::from_secs(5),
        || {
            hs.with_world(|w| {
                objects::get_object(w, &id).is_some_and(|o| o.name == "from the guest")
            })
        },
    );
    let i = t.id.clone();
    t.host_scene.with_world_mut(|w| {
        objects::set_name(w, &i, "from the host".into());
    });
    let gs = t.guest_scene.clone();
    let id = t.id.clone();
    wait_for(
        "the guest to see the host's direct edit",
        Duration::from_secs(5),
        || {
            gs.with_world(|w| {
                objects::get_object(w, &id).is_some_and(|o| o.name == "from the host")
            })
        },
    );
    // The counters are read without locking anything.
    let n = t.guest.net_stats();
    assert!(n.steps > 0 && n.bytes_in > 0 && n.bytes_out > 0, "{n:?}");
    // Undo is the guest's own and crosses the thread.
    assert!(t.guest.can_undo());
    t.guest.close();
    t.host.close();
}

/// A 60 Hz drag at a constant 10 m/s on one editor, sampled at 60 Hz on the other.
/// Prints end-to-end milliseconds (sender world write to the same value in the
/// receiver's world) and the biggest per-frame step against the mean.
fn run_drag(host_sends: bool) -> (f64, f64, f64, f64) {
    let t = threaded();
    let (ss, rs) = if host_sends {
        (t.host_scene.clone(), t.guest_scene.clone())
    } else {
        (t.guest_scene.clone(), t.host_scene.clone())
    };
    const V: f64 = 10.0 / 1000.0; // metres per millisecond
    let id = t.id.clone();
    let epoch = Instant::now();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sampler = {
        let (rs, id, stop) = (rs.clone(), id.clone(), Arc::clone(&stop));
        std::thread::spawn(move || {
            let mut out: Vec<(f64, f64)> = Vec::new();
            let mut next = Instant::now();
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                out.push((epoch.elapsed().as_secs_f64() * 1000.0, x_of(&rs, &id)));
                next += Duration::from_micros(16_667);
                while Instant::now() < next {
                    std::thread::sleep(Duration::from_micros(300));
                }
            }
            out
        })
    };
    // Warm up, then drag for two seconds.
    std::thread::sleep(Duration::from_millis(300));
    let t0 = epoch.elapsed().as_secs_f64() * 1000.0;
    let mut next = Instant::now();
    while epoch.elapsed().as_secs_f64() * 1000.0 < t0 + 2000.0 {
        let now = epoch.elapsed().as_secs_f64() * 1000.0;
        let x = V * (now - t0);
        ss.with_world_mut(|w| {
            objects::set_transform(w, &id, Some([x, 0.0, 0.0]), None, None);
        });
        next += Duration::from_micros(16_667);
        while Instant::now() < next {
            std::thread::sleep(Duration::from_micros(300));
        }
    }
    std::thread::sleep(Duration::from_millis(700));
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    let samples = sampler.join().unwrap();
    // Lag: when the sampler saw a value minus when the sender wrote it.
    let window: Vec<&(f64, f64)> = samples
        .iter()
        .filter(|s| s.0 >= t0 + 400.0 && s.0 <= t0 + 2000.0)
        .collect();
    let mut lags: Vec<f64> = window.iter().map(|s| (s.0 - t0) - s.1 / V).collect();
    lags.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let mean = lags.iter().sum::<f64>() / lags.len() as f64;
    let p95 = lags[(lags.len() as f64 * 0.95) as usize];
    let max = *lags.last().unwrap();
    let steps: Vec<f64> = window.windows(2).map(|w| w[1].1 - w[0].1).collect();
    let mean_step = steps.iter().sum::<f64>() / steps.len() as f64;
    let max_step = steps.iter().cloned().fold(0.0, f64::max);
    let stats = if host_sends {
        t.guest.net_stats()
    } else {
        t.host.net_stats()
    };
    eprintln!(
        "LATENCY {} -> {}: end-to-end mean {mean:.1} ms, p95 {p95:.1} ms, max {max:.1} ms; per-frame step max/mean {:.2}; receiver net: steps {}, max step {} us, pose frames in {}, interp writes {}, lock skips {}",
        if host_sends { "host" } else { "guest" },
        if host_sends { "guest" } else { "host" },
        max_step / mean_step.max(1e-12),
        stats.steps,
        stats.max_step_us,
        stats.pose_frames_in,
        stats.interp_writes,
        stats.lock_skips
    );
    (mean, p95, max, max_step / mean_step.max(1e-12))
}

#[test]
fn a_60hz_drag_host_to_guest_over_loopback_tcp_has_low_latency_and_even_steps() {
    let (mean, p95, _max, ratio) = run_drag(true);
    assert!(mean < 120.0, "mean end-to-end lag {mean:.1} ms");
    assert!(p95 < 200.0, "p95 {p95:.1} ms");
    assert!(ratio < 4.0, "biggest step {ratio:.2}x the mean");
}

#[test]
fn a_60hz_drag_guest_to_host_over_loopback_tcp_has_low_latency_and_even_steps() {
    let (mean, p95, _max, ratio) = run_drag(false);
    assert!(mean < 120.0, "mean end-to-end lag {mean:.1} ms");
    assert!(p95 < 200.0, "p95 {p95:.1} ms");
    assert!(ratio < 4.0, "biggest step {ratio:.2}x the mean");
}

/// Host upload while one object is dragged for two seconds at 60 Hz, by guest count.
#[test]
#[ignore = "measures"]
fn measure_host_upload_by_guests() {
    for guests in [1usize, 2, 4, 8, 16] {
        let host_scene = live();
        let mut id = String::new();
        host_scene.with_world_mut(|w| id = objects::add_object(w, object("cube"), None));
        let wire = crate::core::collab::listen_tcp("127.0.0.1:0", 32).unwrap();
        let addr = wire.local_addr().unwrap().to_string();
        let mut host =
            LevelCollab::host(host_scene.clone(), "maps/net.level", "tok", Box::new(wire));
        host.spawn().unwrap();
        let mut joined = Vec::new();
        for n in 0..guests {
            let scene = live();
            let cw = crate::core::collab::connect_tcp(&addr, Duration::from_secs(5)).unwrap();
            let mut guest = LevelCollab::join(
                scene.clone(),
                "maps/net.level",
                &format!("g{n}"),
                "tok",
                Box::new(cw),
            );
            guest.spawn().unwrap();
            wait_for("a guest to go live", Duration::from_secs(20), || {
                guest.is_live()
            });
            wait_for("the level to arrive", Duration::from_secs(20), || {
                scene.with_world(|w| w.entity_for(&id).is_some())
            });
            joined.push(guest);
        }
        std::thread::sleep(Duration::from_millis(500));
        let before = host.net_stats();
        let start = Instant::now();
        let mut next = Instant::now();
        while start.elapsed() < Duration::from_secs(2) {
            let x = start.elapsed().as_secs_f64() * 10.0;
            host_scene.with_world_mut(|w| {
                objects::set_transform(w, &id, Some([x, 0.0, 0.0]), None, None);
            });
            next += Duration::from_micros(16_667);
            while Instant::now() < next {
                std::thread::sleep(Duration::from_micros(300));
            }
        }
        std::thread::sleep(Duration::from_millis(300));
        let after = host.net_stats();
        eprintln!(
            "UPLOAD guests {guests}: {:.1} KiB/s all, {:.1} KiB/s drag frames",
            (after.bytes_out - before.bytes_out) as f64 / 2.0 / 1024.0,
            (after.pose_bytes_out - before.pose_bytes_out) as f64 / 2.0 / 1024.0
        );
        for mut g in joined {
            g.close();
        }
        host.close();
    }
}
