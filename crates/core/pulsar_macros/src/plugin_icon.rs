//! `plugin_icon!`: a plugin descriptor's `icon`, compiled in.

use std::path::Path;

use proc_macro::TokenStream;
use quote::quote;
use syn::parse_macro_input;
use syn::LitStr;

#[expect(clippy::disallowed_methods)]
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let path = parse_macro_input!(input as LitStr);
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let descriptor = Path::new(&manifest).join(path.value());
    let source = std::fs::read_to_string(&descriptor)
        .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", descriptor.display()));
    let table: toml::Table = toml::from_str(&source)
        .unwrap_or_else(|error| panic!("cannot parse `{}`: {error}", descriptor.display()));
    let Some(value) = table.get("icon") else {
        return quote! { ::core::option::Option::None }.into();
    };
    let icon = value
        .as_str()
        .unwrap_or_else(|| panic!("`icon` in `{}` is not a string", descriptor.display()));
    let extension = Path::new(icon)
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
    let file = descriptor
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(icon);
    let file = LitStr::new(&file.to_string_lossy(), path.span());
    quote! {
        ::core::option::Option::Some((#format, include_bytes!(#file)))
    }
    .into()
}
