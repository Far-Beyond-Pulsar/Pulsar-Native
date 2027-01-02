//! `plugin_icon!`: a plugin descriptor's `icon`, compiled in.

use std::path::Path;

use proc_macro::TokenStream;
use quote::quote;
use syn::parse_macro_input;
use syn::LitStr;

use crate::plugin_files::Descriptor;

#[expect(clippy::disallowed_methods)]
pub(crate) fn read_text(path: &Path) -> Result<String, std::io::Error> {
    std::fs::read_to_string(path)
}

#[expect(clippy::disallowed_methods)]
pub(crate) fn read_bytes(path: &Path) -> Result<Vec<u8>, std::io::Error> {
    std::fs::read(path)
}

pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let path = parse_macro_input!(input as LitStr);
    let descriptor = Descriptor::read(&path);
    let Some(icon) = descriptor.string("icon") else {
        return quote! { ::core::option::Option::None }.into();
    };
    let extension = Path::new(&icon)
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let format = match extension.as_deref() {
        Some("png") => quote!(::pulsar_plugins::IconFormat::Png),
        Some("jpg" | "jpeg") => quote!(::pulsar_plugins::IconFormat::Jpeg),
        Some("webp") => quote!(::pulsar_plugins::IconFormat::Webp),
        Some("svg") => quote!(::pulsar_plugins::IconFormat::Svg),
        _ => panic!(
            "plugin icon `{icon}` has an unknown extension (expected .png, .jpg, .jpeg, .webp or .svg)"
        ),
    };
    let file = descriptor.beside(&icon);
    let file = LitStr::new(&file.to_string_lossy(), path.span());
    quote! {
        ::core::option::Option::Some((#format, include_bytes!(#file)))
    }
    .into()
}
