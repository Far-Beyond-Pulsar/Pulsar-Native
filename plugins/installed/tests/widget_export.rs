//! A widget's animation exported as pictures: each frame shows the pose of its
//! time, what the widget covers has its colour and alpha, and the rest is
//! clear, or the background asked for. Needs a GPU adapter; skips without one.
//! Set `PULSAR_MOVIE_OUT=<folder>` to keep the frames.

#![expect(clippy::disallowed_methods)]

use std::path::{Path, PathBuf};

// A game built for a project with every plugin links them all.
use installed_plugins as _;
use installed_plugins::ui_editor_plugin::model::{
    Asset, Kind, NodeId, SlotKind, TrackTarget, WidgetAsset,
};
use installed_plugins::ui_editor_plugin::movie::{DRIVER_ID, STAGE_LEVEL};
use pulsar_game::standalone::{self, LaunchOptions};
use pulsar_keyframes::{seconds_to_ticks, Interp, Value};
use serde_json::json;

const WIDTH: u32 = 320;
const HEIGHT: u32 = 180;

fn plate(widget: &mut WidgetAsset, offsets: [f32; 4], colour: &str) -> NodeId {
    let mut node = widget.new_node(Kind::Border);
    node.set_prop("background", json!(colour));
    let (id, root) = (node.id, widget.root.id);
    widget.add(root, None, node).unwrap();
    let node = widget.node_mut(id).unwrap();
    node.set_slot(SlotKind::Canvas, "offsets", json!(offsets));
    id
}

/// Two plates, one half covering, the first of which moves 100 to the right in
/// a second. Another animation starts by itself and would hide both.
fn plates() -> WidgetAsset {
    let mut widget = WidgetAsset::new();
    widget.design_size.x = WIDTH as f32;
    widget.design_size.y = HEIGHT as f32;
    let moving = plate(&mut widget, [20.0, 20.0, 60.0, 60.0], "#ff8040");
    let half = plate(&mut widget, [220.0, 100.0, 60.0, 60.0], "#ff804080");
    let target = |node, prop: &str| TrackTarget::Prop {
        node,
        prop: prop.into(),
    };
    let slide = widget.add_animation("Slide");
    let animation = widget.animation_mut(slide).unwrap();
    let second = seconds_to_ticks(1.0);
    animation.duration = second;
    let (translate, x) = (target(moving, "translate"), |x| Value::Vector(vec![x, 0.0]));
    let keys = [
        animation.set_key(&translate, 0, x(0.0)),
        animation.set_key(&translate, second, x(100.0)),
    ];
    let track = &mut animation.tracks[0].keys;
    pulsar_keyframes::set_interp(track, &keys.into(), Interp::Linear);
    let hide = widget.add_animation("Hide");
    let animation = widget.animation_mut(hide).unwrap();
    animation.autoplay = true;
    for node in [moving, half] {
        animation.set_key(&target(node, "opacity"), 0, Value::Number(0.0));
    }
    widget
}

fn has_adapter() -> bool {
    let instance = wgpu::Instance::new(helio_core::wgpu_instance_descriptor().with_env());
    pollster::block_on(instance.request_adapter(&Default::default())).is_ok()
}

fn near(got: [u8; 4], wanted: [u8; 4], what: &str) {
    let same = got.iter().zip(wanted).all(|(a, b)| a.abs_diff(b) <= 3);
    assert!(same, "{what}: {got:?} is not {wanted:?}");
}

fn render(project: &Path, output: &Path, name: &str, background: [u8; 4], webm: bool) {
    let job = output.join(format!("{name}.job.json"));
    std::fs::create_dir_all(output).unwrap();
    let text = json!({
        "level": STAGE_LEVEL,
        "driver": DRIVER_ID,
        "driver_input": {"widget": "ui/plates.widget", "animation": "Slide"},
        "output": ".", "name": name, "width": WIDTH, "height": HEIGHT,
        "frame_rate": {"numerator": 4}, "warmup_frames": 1, "background": background,
        "webm": webm,
        "overwrite": true, "min_free_mb": 64,
    });
    std::fs::write(&job, text.to_string()).unwrap();
    let options = LaunchOptions {
        content: Some(project.to_path_buf()),
        render_movie: Some(job),
        ..Default::default()
    };
    standalone::run_with(options, |_| Ok(())).expect("the movie renders");
}

#[test]
fn an_animation_is_exported_with_its_alpha() {
    if !has_adapter() {
        eprintln!("skipped: no GPU adapter");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("project");
    std::fs::create_dir_all(project.join("ui")).unwrap();
    std::fs::write(project.join("Pulsar.toml"), "").unwrap();
    std::fs::write(project.join("ui/plates.widget"), plates().to_text()).unwrap();
    let output = std::env::var_os("PULSAR_MOVIE_OUT")
        .map_or_else(|| dir.path().join("frames"), PathBuf::from);
    let frame = |name: &str, n: u32| {
        let image = image::open(output.join(format!("{name}.{n:06}.png"))).unwrap();
        image.to_rgba8()
    };

    render(
        &project,
        &output,
        "clear",
        [0; 4],
        pulsar_movie::video::find_encoder().is_ok(),
    );
    let (plate, half) = ([0xff, 0x80, 0x40, 0xff], [0xff, 0x80, 0x40, 0x80]);
    for n in 0..4 {
        let picture = frame("clear", n);
        // A frame is at its number over the frame rate: 25 further each.
        let left = 20 + n * 25;
        let at = |x, y| picture.get_pixel(x, y).0;
        near(at(left + 3, 50), plate, &format!("frame {n}, in the plate"));
        near(at(left + 56, 50), plate, &format!("frame {n}, its right"));
        near(at(left - 3, 50), [0; 4], &format!("frame {n}, left of it"));
        near(
            at(left + 63, 50),
            [0; 4],
            &format!("frame {n}, right of it"),
        );
        near(
            at(250, 130),
            half,
            &format!("frame {n}, the half covering one"),
        );
        near(at(5, 170), [0; 4], &format!("frame {n}, the corner"));
    }
    if pulsar_movie::video::find_encoder().is_ok() {
        let decoded = output.join("decoded.png");
        let done = std::process::Command::new("ffmpeg")
            .args(["-loglevel", "error", "-y", "-c:v", "libvpx-vp9", "-i"])
            .arg(output.join("clear.webm"))
            .args([
                "-frames:v",
                "1",
                "-vf",
                "scale=in_color_matrix=bt709:in_range=tv",
            ])
            .args(["-pix_fmt", "rgba"])
            .arg(&decoded)
            .status()
            .unwrap();
        assert!(done.success());
        let picture = image::open(decoded).unwrap().to_rgba8();
        near(picture.get_pixel(50, 50).0, plate, "the video's plate");
        near(picture.get_pixel(250, 130).0, half, "the video's half one");
        assert_eq!(picture.get_pixel(5, 170).0[3], 0, "the video's corner");
    }
    assert!(
        !output.join("clear.000004.png").exists(),
        "a frame too many"
    );

    render(&project, &output, "blue", [0, 0, 255, 255], false);
    let picture = frame("blue", 0);
    near(picture.get_pixel(5, 170).0, [0, 0, 255, 255], "background");
    near(
        picture.get_pixel(50, 50).0,
        plate,
        "a plate on a background",
    );
    assert_eq!(picture.get_pixel(250, 130).0[3], 255, "nothing is clear");
}
