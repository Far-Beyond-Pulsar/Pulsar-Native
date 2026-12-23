//! Shared image and appearance state for the source editor surfaces.

use std::{collections::HashMap, io::BufReader, path::PathBuf, sync::Arc};

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::{FsProvider, LocalFsProvider};
use gpui::{
    canvas, prelude::*, App, ContentMask, Context, Corners, Entity, Global, ObjectFit, RenderImage,
    Task,
};
use image::{ImageDecoder as _, RgbaImage};
use pulsar_settings::editor::{code_editor, editor_background as keys, NS};

use crate::in_task::InTask as _;

pub const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "webp", "bmp", "tga", "gif"];

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    Code,
    Blueprint,
}

impl Target {
    pub fn from_owner(owner: &str) -> Option<Self> {
        match owner {
            code_editor::OWNER => Some(Self::Code),
            keys::BLUEPRINT_OWNER => Some(Self::Blueprint),
            _ => None,
        }
    }

    fn owner(self) -> &'static str {
        match self {
            Self::Code => code_editor::OWNER,
            Self::Blueprint => keys::BLUEPRINT_OWNER,
        }
    }
}

#[derive(Default)]
struct SharedBackground(HashMap<Target, Entity<Background>>);
impl Global for SharedBackground {}

#[derive(Default)]
pub struct Background {
    path: PathBuf,
    source: Option<Arc<RgbaImage>>,
    image: Option<Arc<RenderImage>>,
    error: Option<String>,
    blur: f32,
    opacity: f32,
    load: Option<Task<()>>,
}

pub fn entity(cx: &mut App) -> Entity<Background> {
    entity_for(Target::Code, cx)
}

pub fn entity_for(target: Target, cx: &mut App) -> Entity<Background> {
    if let Some(background) = cx
        .try_global::<SharedBackground>()
        .and_then(|state| state.0.get(&target))
    {
        return background.clone();
    }
    let background = cx.new(|cx| {
        let mut background = Background::default();
        background.reload(target, cx);
        background
    });
    cx.default_global::<SharedBackground>()
        .0
        .insert(target, background.clone());
    background
}

pub fn apply(target: Target, cx: &mut App) {
    entity_for(target, cx).update(cx, |background, cx| background.reload(target, cx));
}

fn current(target: Target, cx: &App) -> Option<&Background> {
    Some(
        cx.try_global::<SharedBackground>()?
            .0
            .get(&target)?
            .read(cx),
    )
}

pub fn image_for(target: Target, cx: &App) -> Option<Arc<RenderImage>> {
    let background = current(target, cx)?;
    background
        .image
        .as_ref()
        .filter(|_| background.opacity > 0.)
        .cloned()
}

pub fn has_image(cx: &App) -> bool {
    image_for(Target::Code, cx).is_some()
}

pub fn error(target: Target, cx: &App) -> Option<&str> {
    current(target, cx)?.error.as_deref()
}

/// An out-of-flow layer for the editor's existing viewport. Insert it before
/// the editor view, which remains a direct child of the viewport.
pub fn layer(cx: &App) -> Option<impl IntoElement> {
    let image = image_for(Target::Code, cx)?;
    Some(
        canvas(
            |_, _, _| {},
            move |bounds, (), window, _| {
                if bounds.size.width > gpui::px(0.) && bounds.size.height > gpui::px(0.) {
                    let image_bounds = ObjectFit::Cover.get_bounds(bounds, image.size(0));
                    window.with_content_mask(Some(ContentMask { bounds }), |window| {
                        let _ =
                            window.paint_image(image_bounds, Corners::default(), image, 0, false);
                    });
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full(),
    )
}

impl Background {
    fn reload(&mut self, target: Target, cx: &mut Context<Self>) {
        let config = engine_state::settings::global_config();
        let get = |key| config.get(NS, target.owner(), key).ok();
        let number = |key, default: f64| {
            get(key)
                .and_then(|value| value.as_float().ok())
                .filter(|value| value.is_finite())
                .unwrap_or(default)
        };
        let blur = number(keys::BACKGROUND_BLUR, 0.).clamp(0., 32.) as f32;
        let opacity = (1.
            - number(
                keys::BACKGROUND_TRANSPARENCY,
                keys::DEFAULT_BACKGROUND_TRANSPARENCY,
            )
            .clamp(0., 100.)
                / 100.) as f32;
        let path = get(keys::BACKGROUND_IMAGE)
            .and_then(|value| value.as_str().ok().map(PathBuf::from))
            .unwrap_or_default();
        if self.path == path && self.blur == blur && self.opacity == opacity {
            return;
        }
        if self.path != path {
            self.path = path.clone();
            self.source = None;
            self.clear_image(cx);
        }
        self.blur = blur;
        self.opacity = opacity;
        self.error = None;
        self.load = None;
        if path.as_os_str().is_empty() || opacity == 0. {
            self.clear_image(cx);
        } else {
            let source = self.source.clone();
            self.load = Some(cx.in_task(
                TaskDescription::new(
                    "Prepare editor background",
                    "appearance",
                    TaskDuration::Short,
                ),
                move |task| {
                    let source = match source {
                        Some(source) => source,
                        None => {
                            task.set_phase("Decoding the image");
                            Arc::new(decode(path)?)
                        }
                    };
                    task.set_phase("Applying blur and transparency");
                    let image = prepare_image(&source, blur, opacity);
                    Ok::<_, anyhow::Error>((source, image))
                },
                move |background, result, cx| {
                    background.clear_image(cx);
                    match result {
                        Ok((source, image)) => {
                            background.source = Some(source);
                            background.image = Some(image);
                        }
                        Err(error) => {
                            tracing::warn!(%error, "Could not prepare editor background");
                            background.error = Some(format!("Image could not load: {error}"));
                        }
                    }
                    cx.notify();
                },
            ));
        }
        if target == Target::Blueprint {
            cx.refresh_windows();
        }
        cx.notify();
    }

    fn clear_image(&mut self, cx: &mut App) {
        if let Some(image) = self.image.take() {
            cx.drop_image(image, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::bmp::BmpEncoder, ExtendedColorType};
    use std::{io::Cursor, path::Path};

    #[test]
    fn prepares_transparency_without_changing_unblurred_color() {
        let original = image::Rgba([120, 80, 40, 200]);
        let pixels = RgbaImage::from_pixel(2, 2, original);
        let image = prepare_image(&pixels, 0., 0.25);
        assert_eq!(
            &image.as_bytes(0).expect("first frame")[..4],
            &[120, 80, 40, 50]
        );
        assert_eq!(*pixels.get_pixel(0, 0), original);
    }

    #[test]
    fn decodes_a_background_larger_than_the_old_file_limit() -> anyhow::Result<()> {
        let (width, height) = (4096, 2800);
        let pixels = vec![128; width as usize * height as usize * 3];
        let mut bmp = Vec::new();
        BmpEncoder::new(&mut bmp).encode(&pixels, width, height, ExtendedColorType::Rgb8)?;
        assert!(bmp.len() > 32 * 1024 * 1024);
        let decoded = decode_image(Cursor::new(bmp), Path::new("background.bmp"))?;
        let image = prepare_image(&decoded, 0., 1.);
        assert_eq!(
            image.as_bytes(0).map(<[u8]>::len),
            Some(width as usize * height as usize * 4)
        );
        Ok(())
    }
}

fn decode(path: PathBuf) -> anyhow::Result<RgbaImage> {
    let source = BufReader::new(LocalFsProvider::new().open_read(&path)?);
    decode_image(source, &path)
}

fn decode_image(
    source: impl std::io::BufRead + std::io::Seek,
    path: &std::path::Path,
) -> anyhow::Result<RgbaImage> {
    const MAX_DECODED_BYTES: u64 = 384 * 1024 * 1024;
    let mut reader = image::ImageReader::new(source).with_guessed_format()?;
    if reader.format().is_none() {
        reader.set_format(image::ImageFormat::from_path(path)?);
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16384);
    limits.max_image_height = Some(16384);
    limits.max_alloc = Some(MAX_DECODED_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder()?;
    let (width, height) = decoder.dimensions();
    anyhow::ensure!(
        decoder
            .total_bytes()
            .max(u64::from(width) * u64::from(height) * 4)
            <= MAX_DECODED_BYTES,
        "Code editor background exceeds the decoded image memory limit"
    );
    let decoded = image::DynamicImage::from_decoder(decoder)?;
    Ok(if decoded.width() > 4096 || decoded.height() > 4096 {
        decoded
            .resize(4096, 4096, image::imageops::FilterType::Triangle)
            .into_rgba8()
    } else {
        decoded.into_rgba8()
    })
}

fn prepare_image(source: &RgbaImage, blur: f32, opacity: f32) -> Arc<RenderImage> {
    let mut pixels = source.clone();
    if blur > 0. {
        // Filtering transparent pixels is correct in premultiplied color.
        for pixel in pixels.pixels_mut() {
            let alpha = u16::from(pixel.0[3]);
            for channel in &mut pixel.0[..3] {
                *channel = ((u16::from(*channel) * alpha + 127) / 255) as u8;
            }
        }
        pixels = image::imageops::fast_blur(&pixels, blur);
        for pixel in pixels.pixels_mut() {
            let alpha = u16::from(pixel.0[3]);
            for channel in &mut pixel.0[..3] {
                // A fully transparent pixel has no color to restore.
                if let Some(straight) = (u16::from(*channel) * 255 + alpha / 2).checked_div(alpha) {
                    *channel = straight.min(255) as u8;
                }
            }
        }
    }
    // Bake the transparency too, so painting needs only a standard image draw.
    for pixel in pixels.pixels_mut() {
        pixel.0[3] = (f32::from(pixel.0[3]) * opacity).round() as u8;
    }
    Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
        pixels
    )]))
}
