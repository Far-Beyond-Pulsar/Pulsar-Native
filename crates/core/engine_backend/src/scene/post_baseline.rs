//! The post-process baseline of every renderer the engine makes: the editor's
//! viewport, a game's window, Play, a headset.
//!
//! The frame's post settings start from the host's baseline
//! (`helio_pass_postprocess::POST_BASELINE`): the tone map's stand-in, and
//! what a post-settings publisher (the post plugin's camera rows and
//! volumes) blends over. The engine's comes from the project's graphics
//! settings (`bloom_enabled`, `bloom_intensity`) and the host's display, and is
//! published by `SceneRenderer`, which every host draws through, so a level has one look
//! wherever it is drawn. Every other setting stays at Helio's default.
//! Authored camera rows and volumes in the level override it.

use helio_pass_postprocess::PostProcessSettings;

/// The post-process values the project's settings control.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PostBaseline {
    pub bloom_enabled: bool,
    /// Helio units: the fraction of extracted bright light that is scattered.
    pub bloom_intensity: f32,
    /// How far above white the host's display goes; 1 for an SDR one.
    pub display_headroom: f32,
}

impl PostBaseline {
    /// Resolve from the project graphics settings and what the host shows
    /// (`bloom_shown`: the editor's Bloom toggle; true in a game).
    ///
    /// Bloom shows only when both the project and the host enable it. The project's intensity is a multiplier on Helio's default, so the
    /// schema default of 1.0 renders Helio's calibrated look.
    pub fn resolve(
        project_bloom_enabled: bool,
        project_bloom_intensity: f64,
        bloom_shown: bool,
    ) -> Self {
        let intensity = if project_bloom_intensity.is_finite() {
            project_bloom_intensity.clamp(0.0, 5.0) as f32
        } else {
            1.0
        };
        Self {
            bloom_enabled: project_bloom_enabled && bloom_shown,
            bloom_intensity: PostProcessSettings::default().bloom_intensity * intensity,
            display_headroom: 1.0,
        }
    }

    /// Read the project graphics settings; missing values use the schema
    /// defaults (bloom on, intensity 1.0).
    pub fn from_project_settings(bloom_shown: bool) -> Self {
        use engine_state::settings::{global_config, ConfigValue, NS_PROJECT};
        let setting = |key: &str| global_config().get(NS_PROJECT, "graphics", key).ok();
        let enabled = match setting("bloom_enabled") {
            Some(ConfigValue::Bool(value)) => value,
            _ => true,
        };
        let intensity = match setting("bloom_intensity") {
            Some(ConfigValue::Float(value)) => value,
            Some(ConfigValue::Int(value)) => value as f64,
            _ => 1.0,
        };
        Self::resolve(enabled, intensity, bloom_shown)
    }

    /// The post settings this baseline stands for.
    pub fn settings(self) -> PostProcessSettings {
        PostProcessSettings {
            bloom_enabled: self.bloom_enabled,
            bloom_intensity: self.bloom_intensity,
            display_headroom: self.display_headroom,
            ..PostProcessSettings::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_and_the_project_both_gate_bloom() {
        assert!(PostBaseline::resolve(true, 1.0, true).bloom_enabled);
        assert!(
            !PostBaseline::resolve(true, 1.0, false).bloom_enabled,
            "toolbar off"
        );
        assert!(
            !PostBaseline::resolve(false, 1.0, true).bloom_enabled,
            "project off"
        );
    }

    #[test]
    fn project_intensity_scales_helio_default() {
        let helio_default = PostProcessSettings::default().bloom_intensity;
        assert_eq!(
            PostBaseline::resolve(true, 1.0, true).bloom_intensity,
            helio_default
        );
        assert_eq!(
            PostBaseline::resolve(true, 2.0, true).bloom_intensity,
            helio_default * 2.0
        );
        assert_eq!(
            PostBaseline::resolve(true, 9.0, true).bloom_intensity,
            helio_default * 5.0,
            "clamped to the schema range"
        );
        assert_eq!(
            PostBaseline::resolve(true, f64::NAN, true).bloom_intensity,
            helio_default
        );
    }

    #[test]
    fn the_baseline_changes_only_bloom() {
        let off = PostBaseline::resolve(true, 1.0, false).settings();
        let mut expected = PostProcessSettings::default();
        expected.bloom_enabled = false;
        assert_eq!(
            bytemuck::bytes_of(&off.to_gpu()),
            bytemuck::bytes_of(&expected.to_gpu())
        );
    }
}
