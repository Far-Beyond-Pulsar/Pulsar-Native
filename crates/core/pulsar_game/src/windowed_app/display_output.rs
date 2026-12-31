//! What a window sends its display: sRGB, or on an HDR display its own range.
//!
//! HDR is the window's to choose, like vsync: the project's `window.hdr_output`
//! or the player's option, where the display is an HDR one now. The renderer
//! then draws into a float target that holds light above white
//! ([`helio::HDR_TARGET`]), and [`helio::DisplayEncoder`] turns the finished
//! picture, widgets included, into the surface's values.

use std::time::Duration;

use helio::{DisplayEncoder, DisplayEncoding, DisplayOutput, HDR_TARGET, SCRGB_WHITE_NITS};

use super::{GameWindow, SceneTarget};
use crate::clock::Instant;

/// How often a window that wants HDR asks what its display is: the system does
/// not say when HDR is switched on or its brightness changes.
const ASK_AGAIN: Duration = Duration::from_secs(2);
/// How soon it asks after it moved or got the focus. Moving tells often.
const ASK_SOON: Duration = Duration::from_millis(250);

/// The peak of an HDR display that does not say, in cd/m²: what most HDR films
/// and games are graded for.
const UNKNOWN_PEAK_NITS: f32 = 1000.0;
/// The white of the user interface where the system does not say (ITU-R BT.2408).
const UNKNOWN_WHITE_NITS: f32 = 203.0;

/// How a surface is configured, and what its values mean.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SurfaceMode {
    pub format: wgpu::TextureFormat,
    pub color_space: wgpu::SurfaceColorSpace,
    pub output: DisplayOutput,
}

impl SurfaceMode {
    /// The mode every surface has.
    pub fn sdr(caps: &wgpu::SurfaceCapabilities) -> Self {
        let srgb = caps.formats.iter().find(|format| format.has_srgb_suffix());
        Self {
            format: srgb.copied().unwrap_or(caps.formats[0]),
            color_space: wgpu::SurfaceColorSpace::Auto,
            output: DisplayOutput::SDR,
        }
    }

    /// The mode for the display behind the surface, if that is an HDR one now
    /// and the surface can show it.
    pub fn hdr(caps: &wgpu::SurfaceCapabilities, display: &wgpu::DisplayHdrInfo) -> Option<Self> {
        use wgpu::{SurfaceColorSpace as Space, SurfaceColorSpaces as Spaces};
        // HDR10 first: a third of the memory traffic of a float image, and shown
        // without the system's compositor on more displays.
        const PQ: (wgpu::TextureFormat, Spaces) =
            (wgpu::TextureFormat::Rgb10a2Unorm, Spaces::BT2100_PQ);
        const LINEAR: (wgpu::TextureFormat, Spaces) = (
            wgpu::TextureFormat::Rgba16Float,
            Spaces::EXTENDED_SRGB_LINEAR,
        );
        let offers = |(format, space): (_, Spaces)| caps.color_spaces(format).contains(space);
        let linear = |white, headroom| Self {
            format: LINEAR.0,
            color_space: Space::ExtendedSrgbLinear,
            output: DisplayOutput {
                encoding: DisplayEncoding::ExtendedLinear,
                white,
                headroom,
            },
        };
        // Apple's displays say how far above white they go, not how bright
        // either is; that is less while nothing uses it.
        if let Some(room) = display.headroom {
            let most = room.potential.or(room.current).unwrap_or(1.0);
            return (most > 1.0 && offers(LINEAR))
                .then(|| linear(1.0, room.current.unwrap_or(most).max(1.0)));
        }
        // Windows offers HDR on every display. Elsewhere the offer is all there
        // is to go by.
        if display.coarse.and_then(|coarse| coarse.high_dynamic_range) == Some(false) {
            return None;
        }
        let known = |nits: Option<f32>| nits.filter(|nits| nits.is_finite() && *nits > 0.0);
        let luminance = display.luminance;
        let white = known(luminance.and_then(|levels| levels.sdr_white_nits));
        let peak = known(luminance.and_then(|levels| levels.max_nits));
        let white = white.unwrap_or(UNKNOWN_WHITE_NITS);
        let headroom = (peak.unwrap_or(UNKNOWN_PEAK_NITS) / white).max(1.0);
        if offers(PQ) {
            return Some(Self {
                format: PQ.0,
                color_space: Space::Bt2100Pq,
                output: DisplayOutput {
                    encoding: DisplayEncoding::Pq,
                    white,
                    headroom,
                },
            });
        }
        offers(LINEAR).then(|| linear(white / SCRGB_WHITE_NITS, headroom))
    }

    /// What the renderer draws into for it.
    fn target_format(&self) -> wgpu::TextureFormat {
        match self.output.encoding {
            DisplayEncoding::Sdr => self.format,
            _ => HDR_TARGET,
        }
    }
}

/// A window's part in it.
pub(super) struct WindowOutput {
    shown: DisplayOutput,
    /// Whether the display is an HDR one, as asked last.
    available: bool,
    /// Whether the game or the project wants HDR, as followed last.
    wanted: bool,
    ask_at: Option<Instant>,
    encoder: Option<DisplayEncoder>,
}

impl WindowOutput {
    pub fn new(now: Instant) -> Self {
        Self {
            shown: DisplayOutput::SDR,
            available: false,
            wanted: false,
            ask_at: Some(now),
            encoder: None,
        }
    }

    /// The window may be on another display now.
    pub fn ask_soon(&mut self, now: Instant) {
        let soon = now + ASK_SOON;
        self.ask_at = Some(self.ask_at.map_or(soon, |at| at.min(soon)));
    }

    /// Whether the display shows HDR now.
    pub fn is_hdr(&self) -> bool {
        self.shown.encoding != DisplayEncoding::Sdr
    }

    pub fn is_available(&self) -> bool {
        self.available
    }

    /// Record the finished `scene` into the surface's `image`.
    pub fn present(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        scene: &SceneTarget,
        image: &wgpu::Texture,
    ) {
        // An SDR picture is what the surface holds already.
        if !self.is_hdr() && scene.texture.format() == image.format() {
            // The image can be a frame behind a resize that has not been
            // applied yet: copy what both have.
            let extent = wgpu::Extent3d {
                width: scene.texture.width().min(image.width()),
                height: scene.texture.height().min(image.height()),
                depth_or_array_layers: 1,
            };
            encoder.copy_texture_to_texture(
                scene.texture.as_image_copy(),
                image.as_image_copy(),
                extent,
            );
            return;
        }
        if (self.encoder.as_ref()).is_none_or(|made| made.format() != image.format()) {
            self.encoder = Some(DisplayEncoder::new(device, image.format()));
        }
        if let Some(display) = &mut self.encoder {
            let view = image.create_view(&Default::default());
            display.encode(device, queue, encoder, &scene.view, &view, self.shown);
        }
    }
}

impl GameWindow {
    /// Send the display HDR while that is `wanted` and the display has it on.
    pub(super) fn follow_display(&mut self, adapter: &wgpu::Adapter, wanted: bool) {
        let now = Instant::now();
        let changed = std::mem::replace(&mut self.output.wanted, wanted) != wanted;
        if !changed && self.output.ask_at.is_none_or(|at| at > now) {
            return;
        }
        let Some(surface) = &self.surface else {
            return;
        };
        self.output.ask_at = wanted.then(|| now + ASK_AGAIN);
        let caps = surface.get_capabilities(adapter);
        if caps.formats.is_empty() {
            return;
        }
        let hdr = SurfaceMode::hdr(&caps, &surface.display_hdr_info(adapter));
        self.output.available = hdr.is_some();
        let mode = hdr
            .filter(|_| wanted)
            .unwrap_or_else(|| SurfaceMode::sdr(&caps));
        let config = &mut self.surface_config;
        if (config.format, config.color_space) != (mode.format, mode.color_space) {
            (config.format, config.color_space) = (mode.format, mode.color_space);
            surface.configure(&self.device, config);
        }
        if std::mem::replace(&mut self.output.shown, mode.output) != mode.output {
            tracing::info!(?mode, "Display output");
        }
        self.renderer
            .renderer
            .set_surface_format(mode.target_format());
    }

    /// Bring what the scene is drawn into in step with the renderer, which goes
    /// on in the old format until its passes are built for the new one.
    pub(super) fn follow_target_format(&mut self) {
        let format = self.renderer.renderer.target_format();
        if self.scene_target.texture.format() != format {
            self.scene_target = SceneTarget::new(&self.device, &self.surface_config, format);
        }
        self.renderer.set_display_headroom(if format == HDR_TARGET {
            self.output.shown.headroom
        } else {
            1.0
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::{SurfaceColorSpaces as Spaces, TextureFormat as Format};

    /// As a surface of Direct3D 12 offers them, on any display.
    fn windows() -> wgpu::SurfaceCapabilities {
        let formats = [
            (Format::Bgra8UnormSrgb, Spaces::SRGB),
            (Format::Rgba16Float, Spaces::EXTENDED_SRGB_LINEAR),
            (Format::Rgb10a2Unorm, Spaces::SRGB | Spaces::BT2100_PQ),
        ];
        offering(&formats)
    }

    fn offering(formats: &[(Format, Spaces)]) -> wgpu::SurfaceCapabilities {
        wgpu::SurfaceCapabilities {
            formats: formats.iter().map(|(format, _)| *format).collect(),
            format_capabilities: formats
                .iter()
                .map(|&(format, color_spaces)| wgpu::SurfaceFormatCapabilities {
                    format,
                    color_spaces,
                })
                .collect(),
            ..Default::default()
        }
    }

    fn display(hdr: bool, peak: Option<f32>, white: Option<f32>) -> wgpu::DisplayHdrInfo {
        wgpu::DisplayHdrInfo {
            luminance: Some(wgpu::DisplayLuminance {
                max_nits: peak,
                sdr_white_nits: white,
                ..Default::default()
            }),
            coarse: Some(wgpu::DisplayCoarseRange {
                high_dynamic_range: Some(hdr),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[test]
    fn hdr10_goes_to_a_display_that_has_hdr_on() {
        let caps = windows();
        let mode = SurfaceMode::hdr(&caps, &display(true, Some(1500.0), Some(240.0))).unwrap();
        assert_eq!(mode.format, Format::Rgb10a2Unorm);
        assert_eq!(mode.color_space, wgpu::SurfaceColorSpace::Bt2100Pq);
        assert_eq!(
            mode.output,
            DisplayOutput {
                encoding: DisplayEncoding::Pq,
                white: 240.0,
                headroom: 6.25,
            }
        );
        assert_eq!(mode.target_format(), HDR_TARGET);

        // The same surface while Windows has HDR off, whatever the panel can do.
        let off = display(false, Some(1500.0), Some(80.0));
        assert_eq!(SurfaceMode::hdr(&caps, &off), None);
        let sdr = SurfaceMode::sdr(&caps);
        assert_eq!(sdr.format, Format::Bgra8UnormSrgb);
        assert_eq!(sdr.target_format(), Format::Bgra8UnormSrgb);
    }

    #[test]
    fn levels_a_display_does_not_say_are_the_usual_ones() {
        let caps = windows();
        for info in [
            display(true, None, None),
            display(true, Some(0.0), Some(f32::NAN)),
            Default::default(),
        ] {
            let output = SurfaceMode::hdr(&caps, &info).unwrap().output;
            assert_eq!(output.white, UNKNOWN_WHITE_NITS);
            assert_eq!(output.headroom, UNKNOWN_PEAK_NITS / UNKNOWN_WHITE_NITS);
        }
        // A white above the peak leaves no headroom, and not less than none.
        let dim = SurfaceMode::hdr(&caps, &display(true, Some(300.0), Some(480.0))).unwrap();
        assert_eq!(dim.output.headroom, 1.0);
    }

    #[test]
    fn a_surface_without_hdr10_gets_linear_light() {
        let caps = offering(&[
            (Format::Bgra8UnormSrgb, Spaces::SRGB),
            (Format::Rgba16Float, Spaces::EXTENDED_SRGB_LINEAR),
        ]);
        let windows = SurfaceMode::hdr(&caps, &display(true, Some(1000.0), Some(200.0))).unwrap();
        assert_eq!(windows.format, Format::Rgba16Float);
        assert_eq!((windows.output.white, windows.output.headroom), (2.5, 5.0));

        let apple = |current, potential| wgpu::DisplayHdrInfo {
            headroom: Some(wgpu::DisplayHeadroom {
                current: Some(current),
                potential: Some(potential),
                ..Default::default()
            }),
            ..Default::default()
        };
        let mode = SurfaceMode::hdr(&caps, &apple(4.0, 16.0)).unwrap();
        assert_eq!((mode.output.white, mode.output.headroom), (1.0, 4.0));
        assert_eq!(SurfaceMode::hdr(&caps, &apple(1.0, 1.0)), None);

        let sdr = offering(&[(Format::Bgra8UnormSrgb, Spaces::SRGB)]);
        assert_eq!(SurfaceMode::hdr(&sdr, &Default::default()), None);
    }
}
