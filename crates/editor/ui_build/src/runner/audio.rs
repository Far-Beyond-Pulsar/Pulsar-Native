//! Audio feedback for build outcomes.

use std::io::Cursor;
use std::sync::OnceLock;

use rodio::{Decoder, DeviceSinkBuilder, Player, mixer::Mixer};

const BUILD_SUCCESS_SOUND: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../assets/sound/success.mp3"
));
const BUILD_ERROR_SOUND: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../assets/sound/error.mp3"
));

/// `success.mp3` is mastered 10 LU louder than `error.mp3` (-8 and -18 LUFS,
/// Pulsar-Native#2659): played at -10 dB, both cues are as loud at one volume.
const SUCCESS_GAIN: f32 = 0.316;

/// The default output's mixer. The device's sink itself cannot live in a
/// static: on macOS its CoreAudio stream is not `Send`. It is opened once and
/// leaked, as a static would keep it, so the mixer keeps playing.
static OUTPUT_MIXER: OnceLock<Option<Mixer>> = OnceLock::new();

pub fn play_build_success() {
    if !enabled("play_success_sound") {
        return;
    }
    play(BUILD_SUCCESS_SOUND, SUCCESS_GAIN);
}

pub fn play_build_error() {
    if !enabled("play_error_sound") {
        return;
    }
    play(BUILD_ERROR_SOUND, 1.0);
}

fn enabled(key: &str) -> bool {
    engine_state::global_config()
        .get(
            engine_state::settings::NS_EDITOR,
            "build_notifications",
            key,
        )
        .ok()
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(true)
}

fn volume() -> f32 {
    engine_state::global_config()
        .get(
            engine_state::settings::NS_EDITOR,
            "build_notifications",
            "volume",
        )
        .ok()
        .and_then(|value| value.as_float().ok())
        .unwrap_or(1.0)
        .clamp(0.0, 1.0) as f32
}

fn play(sound: &'static [u8], gain: f32) {
    // Device setup and MP3 decoding can take a moment. Keep it off the UI task.
    editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new("ui build: play", editor_task_queue::ThreadRole::Io)
            .owner("ui_build"),
        move || {
            let Some(mixer) = OUTPUT_MIXER
                .get_or_init(|| {
                    let stream = DeviceSinkBuilder::open_default_sink().ok()?;
                    let mixer = stream.mixer().clone();
                    std::mem::forget(stream);
                    Some(mixer)
                })
                .as_ref()
            else {
                tracing::warn!("Could not open the default audio output for build sound");
                return;
            };

            let decoder = match Decoder::try_from(Cursor::new(sound)) {
                Ok(decoder) => decoder,
                Err(error) => {
                    tracing::warn!(%error, "Could not decode build notification sound");
                    return;
                }
            };

            let player = Player::connect_new(mixer);
            player.set_volume(volume() * gain);
            player.append(decoder);
            player.detach();
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(sound: &'static [u8]) -> f64 {
        let decoder = Decoder::try_from(Cursor::new(sound)).expect("the sound decodes");
        let (sum, count) = decoder.fold((0.0_f64, 0_u64), |(sum, count), sample| {
            let sample = f64::from(sample);
            (sum + sample * sample, count + 1)
        });
        (sum / count.max(1) as f64).sqrt()
    }

    #[test]
    fn the_success_cue_is_not_much_louder_than_the_error_cue() {
        let success = rms(BUILD_SUCCESS_SOUND) * f64::from(SUCCESS_GAIN);
        // Within 6 dB.
        assert!(success < rms(BUILD_ERROR_SOUND) * 2.0, "{success}");
    }
}
