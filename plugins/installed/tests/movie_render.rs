//! The movie render process over a sample project with every plugin linked:
//! `--render-movie` writes its frames, what moves in the level moves between
//! them, and a second run only renders what is missing.
//!
//! Needs a GPU adapter. Set `PULSAR_MOVIE_OUT=<folder>` to keep the frames
//! and look at them.

#![expect(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

// A game built for a project with every plugin links them all.
use installed_plugins as _;
use pulsar_game::standalone::{self, LaunchOptions};
use serde_json::json;

const WIDTH: u32 = 480;
const HEIGHT: u32 = 270;
const FRAMES: u32 = 6;

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        // Another run's caches.
        if entry.file_name() == ".pulsar" {
            continue;
        }
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn render(project: &Path, job: &Path) {
    let options = LaunchOptions {
        content: Some(project.to_path_buf()),
        render_movie: Some(job.to_path_buf()),
        ..Default::default()
    };
    standalone::run_with(options, |_| Ok(())).expect("the movie renders");
}

fn pixels(path: &Path) -> Vec<u8> {
    let image = image::open(path).unwrap().to_rgba8();
    assert_eq!(image.dimensions(), (WIDTH, HEIGHT));
    image.into_raw()
}

#[test]
fn a_sample_level_renders_to_frames_and_resumes() {
    if pollster::block_on(
        wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env())
            .request_adapter(&Default::default()),
    )
    .is_err()
    {
        eprintln!("skipped: no GPU adapter");
        return;
    }
    let repository = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    copy(
        &repository.join("assets/examples/physics_playground"),
        &project,
    );
    let output = std::env::var_os("PULSAR_MOVIE_OUT")
        .map_or_else(|| dir.path().join("frames"), PathBuf::from);
    let job = dir.path().join("job.json");
    std::fs::write(
        &job,
        json!({
            "driver": "pulsar.movie.play",
            "driver_input": { "seconds": f64::from(FRAMES) / 6.0 },
            "output": output,
            "name": "playground",
            "width": WIDTH,
            "height": HEIGHT,
            "frame_rate": { "numerator": 6 },
            "warmup_frames": 8,
            "samples": 4,
            "exr": true,
            "overwrite": std::env::var_os("PULSAR_MOVIE_OUT").is_some(),
        })
        .to_string(),
    )
    .unwrap();

    render(&project, &job);
    let frame = |n: u32| output.join(format!("playground.{n:06}.png"));
    let first = pixels(&frame(0));
    let last = pixels(&frame(FRAMES - 1));
    assert!(!frame(FRAMES).exists(), "one frame too many");
    assert!(frame(0).with_extension("exr").is_file(), "no EXR written");
    let lit = first.chunks(4).filter(|p| p[..3] != first[..3]).count();
    assert!(lit > 1000, "the first frame is flat: {lit} pixels differ");
    let moved = first
        .iter()
        .zip(&last)
        .filter(|(a, b)| a.abs_diff(**b) > 24);
    assert!(moved.count() > 200, "nothing moved between first and last");

    // Resume: one frame gone, the rest left alone.
    if std::env::var_os("PULSAR_MOVIE_OUT").is_some() {
        return;
    }
    std::fs::remove_file(frame(2)).unwrap();
    let written = std::fs::metadata(frame(3)).unwrap().modified().unwrap();
    render(&project, &job);
    pixels(&frame(2));
    assert_eq!(
        std::fs::metadata(frame(3)).unwrap().modified().unwrap(),
        written,
        "a finished frame was rendered again"
    );
}
