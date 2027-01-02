//! `plugin_readme!`: a plugin descriptor's README and its images, compiled in.
//!
//! An image that is not a PNG, JPEG or WebP, is over the 2 MB limit or cannot
//! be read is left out of the compiled images, so the README keeps its
//! Markdown image and the page shows its alt text instead.

use std::path::{Component, Path, PathBuf};

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use pulldown_cmark::{Event, Options, Parser, Tag};
use quote::quote;
use syn::parse_macro_input;
use syn::LitStr;

use crate::plugin_files::Descriptor;

const MAX_README: usize = 64 * 1024;
const MAX_IMAGE: usize = 2 * 1024 * 1024;

pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let path = parse_macro_input!(input as LitStr);
    let descriptor = Descriptor::read(&path);
    let named = descriptor
        .string("readme")
        .filter(|name| !name.trim().is_empty());
    let cargo = std::env::var("CARGO_PKG_README")
        .ok()
        .filter(|name| !name.trim().is_empty());
    let readme_file = if let Some(name) = &named {
        descriptor.beside(name.trim())
    } else if let Some(name) = &cargo {
        descriptor.in_manifest(name.trim())
    } else {
        return quote! { ::core::option::Option::None }.into();
    };
    let text = crate::plugin_icon::read_text(&readme_file)
        .unwrap_or_else(|error| panic!("plugin README `{}`: {error}", readme_file.display()));
    if text.len() > MAX_README {
        panic!(
            "plugin README `{}` is {} bytes, over the 64 KB limit",
            readme_file.display(),
            text.len()
        );
    }

    let mut images: Vec<(String, PathBuf, TokenStream2)> = Vec::new();
    for image in standalone_images(&text) {
        if is_remote(&image) {
            continue;
        }
        if images.iter().any(|(seen, ..)| seen == &image) {
            continue;
        }
        let file = resolve_image(&readme_file, &image);
        let Some(format) = image_format(&image) else {
            continue;
        };
        let Ok(bytes) = crate::plugin_icon::read_bytes(&file) else {
            continue;
        };
        if bytes.len() > MAX_IMAGE {
            continue;
        }
        images.push((image, file, format));
    }

    let image_exprs: Vec<TokenStream2> = images
        .iter()
        .map(|(image, file, format)| {
            let path = LitStr::new(image, proc_macro2::Span::call_site());
            let file = LitStr::new(&file.to_string_lossy(), proc_macro2::Span::call_site());
            quote! {
                ::pulsar_plugins::PluginReadmeImage {
                    path: #path,
                    format: #format,
                    bytes: include_bytes!(#file),
                }
            }
        })
        .collect();
    let readme_file = LitStr::new(
        &readme_file.to_string_lossy(),
        proc_macro2::Span::call_site(),
    );
    quote! {
        ::core::option::Option::Some((include_str!(#readme_file), &[#(#image_exprs),*]))
    }
    .into()
}

/// The images that stand on a line of their own (only whitespace around them
/// on that line): the ones shown as pictures, not as alternative text in a
/// line.
fn standalone_images(markdown: &str) -> Vec<String> {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut found = Vec::new();
    for (event, range) in Parser::new_ext(markdown, options).into_offset_iter() {
        if let Event::Start(Tag::Image { dest_url, .. }) = event {
            if on_own_line(markdown, &range) {
                found.push(dest_url.to_string());
            }
        }
    }
    found
}

fn on_own_line(source: &str, range: &std::ops::Range<usize>) -> bool {
    let line_start = source[..range.start].rfind('\n').map_or(0, |at| at + 1);
    let line_end = source[range.end..]
        .find('\n')
        .map_or(source.len(), |at| range.end + at);
    source[line_start..range.start].trim().is_empty()
        && source[range.end..line_end].trim().is_empty()
}

fn image_format(image: &str) -> Option<TokenStream2> {
    let extension = Path::new(image)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("png") => Some(quote!(::pulsar_plugins::IconFormat::Png)),
        Some("jpg" | "jpeg") => Some(quote!(::pulsar_plugins::IconFormat::Jpeg)),
        Some("webp") => Some(quote!(::pulsar_plugins::IconFormat::Webp)),
        _ => None,
    }
}

fn resolve_image(readme_file: &Path, image: &str) -> PathBuf {
    let path = Path::new(image);
    let allowed = !image.is_empty()
        && !image.starts_with('/')
        && !image.starts_with('\\')
        && !path.is_absolute()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_) | Component::CurDir));
    if !allowed {
        panic!(
            "plugin README `{}`: image `{image}` is not a relative path inside the plugin's folder",
            readme_file.display()
        );
    }
    readme_file
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(path)
}

fn is_remote(url: &str) -> bool {
    if url.starts_with("//") {
        return true;
    }
    let before = url.split(['/', '?', '#']).next().unwrap_or(url);
    let Some((scheme, _)) = before.split_once(':') else {
        return false;
    };
    !scheme.is_empty()
        && scheme.starts_with(|c: char| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}
