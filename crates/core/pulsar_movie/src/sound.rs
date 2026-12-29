//! The movie's sound: the seam a plugin that makes sound registers
//! ([`MovieSoundRegistration`]), and the WAV file written from it.
//!
//! The host cannot pull samples out of a plugin's session, so it pushes the
//! clock: before each tick it says how far the movie is
//! ([`MovieSound::advance_to`]), the plugin mixes up to there in its own
//! systems during the tick, and the host takes what was mixed
//! ([`MovieSound::take`]). No device plays, and nothing reads a wall clock.

use std::path::Path;

use engine_fs::virtual_fs;
use pulsar_scenedb::World;

/// Frames a second of every movie's sound, stereo.
pub const SAMPLE_RATE: u32 = 48_000;

/// A plugin's mix of one render process.
pub trait MovieSound {
    /// The level is loaded and no tick has run.
    fn prepare(&mut self, world: &mut World);

    /// The movie is about to be ticked to `time` seconds: mix up to there
    /// during the tick, heard from the camera at `position` looking `forward`
    /// (`None` before the first shot).
    fn advance_to(&mut self, world: &mut World, time: f64, listener: Option<Listener>);

    /// Append the frames mixed since the last call, left and right.
    fn take(&mut self, world: &mut World, out: &mut Vec<[f32; 2]>);
}

/// Where the movie is heard from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Listener {
    pub position: [f64; 3],
    pub forward: [f32; 3],
    pub up: [f32; 3],
}

/// A plugin's sound for movies.
pub struct MovieSoundRegistration {
    /// The registering package (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    pub id: &'static str,
    pub create: fn() -> Box<dyn MovieSound>,
}

impl pulsar_plugins::Contribution for MovieSoundRegistration {
    const CATEGORY: &'static str = "movie.sound";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_owned()
    }
}

pulsar_plugins::registration!(MovieSoundRegistration);

/// The sound of the first enabled plugin that offers one.
pub fn create() -> Result<Box<dyn MovieSound>, String> {
    pulsar_plugins::registered::<MovieSoundRegistration>()
        .next()
        .map(|registration| (registration.create)())
        .ok_or_else(|| {
            "the job asks for `audio`, and no plugin in this program makes sound (is the audio \
             plugin enabled?)"
                .to_owned()
        })
}

/// The frame of the movie's sound at `time` seconds.
pub fn frame_at(time: f64) -> u64 {
    (time * f64::from(SAMPLE_RATE)).round().max(0.0) as u64
}

/// A 16-bit stereo WAV file of `frames`.
pub fn wav(frames: &[[f32; 2]]) -> Result<Vec<u8>, String> {
    let data = u32::try_from(frames.len() * 4)
        .ok()
        .filter(|data| *data <= u32::MAX - 44)
        .ok_or("the sound is too long for one WAV file (4 GB)")?;
    let mut file = Vec::with_capacity(44 + data as usize);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + data).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    // PCM, two channels.
    file.extend_from_slice(&1u16.to_le_bytes());
    file.extend_from_slice(&2u16.to_le_bytes());
    file.extend_from_slice(&SAMPLE_RATE.to_le_bytes());
    file.extend_from_slice(&(SAMPLE_RATE * 4).to_le_bytes());
    file.extend_from_slice(&4u16.to_le_bytes());
    file.extend_from_slice(&16u16.to_le_bytes());
    file.extend_from_slice(b"data");
    file.extend_from_slice(&data.to_le_bytes());
    for sample in frames.iter().flatten() {
        let sample = if sample.is_finite() { *sample } else { 0.0 };
        let sample = (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16;
        file.extend_from_slice(&sample.to_le_bytes());
    }
    Ok(file)
}

/// Write the part of `mixed` (which starts at time 0) from `from` to `to`
/// seconds to `path`, silence where nothing was mixed.
pub fn write_wav(path: &Path, mixed: &[[f32; 2]], from: f64, to: f64) -> Result<(), String> {
    let (first, end) = (frame_at(from) as usize, frame_at(to) as usize);
    let mut cut = vec![[0.0; 2]; end.saturating_sub(first)];
    if let Some(have) = mixed.get(first.min(mixed.len())..end.min(mixed.len())) {
        cut[..have.len()].copy_from_slice(have);
    }
    virtual_fs::write_file_atomically(path, &wav(&cut)?)
        .map_err(|e| format!("cannot write {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_holds_its_frames_and_says_so() {
        let file = wav(&[[1.0, -1.0], [2.0, f32::NAN]]).unwrap();
        assert_eq!(file.len(), 44 + 8);
        assert_eq!(&file[..4], b"RIFF");
        assert_eq!(&file[40..44], &8u32.to_le_bytes());
        let sample = |n: usize| i16::from_le_bytes([file[44 + n * 2], file[45 + n * 2]]);
        assert_eq!(
            [sample(0), sample(1), sample(2), sample(3)],
            [i16::MAX, -i16::MAX, i16::MAX, 0]
        );
    }

    #[test]
    fn the_range_is_cut_out_and_padded_with_silence() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        let mixed = vec![[0.5, 0.5]; 100];
        let second = 1.0 / f64::from(SAMPLE_RATE);
        write_wav(&path, &mixed, 90.0 * second, 130.0 * second).unwrap();
        let file = virtual_fs::read_file(&path).unwrap();
        assert_eq!(file.len(), 44 + 40 * 4);
        assert_eq!(&file[file.len() - 4..], &[0, 0, 0, 0]);
        assert_eq!(frame_at(1.0 / 24.0), 2000);
    }
}
