//! The GPUI image format of a plugin's icon or logo.

use gpui::ImageFormat;

pub fn image_format(format: pulsar_plugins::IconFormat) -> ImageFormat {
    match format {
        pulsar_plugins::IconFormat::Png => ImageFormat::Png,
        pulsar_plugins::IconFormat::Jpeg => ImageFormat::Jpeg,
        pulsar_plugins::IconFormat::Webp => ImageFormat::Webp,
        pulsar_plugins::IconFormat::Svg => ImageFormat::Svg,
    }
}
