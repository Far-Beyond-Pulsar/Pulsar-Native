//! `plugin_document!`: a text of a plugin, compiled in.

use std::path::Path;

use proc_macro::TokenStream;
use quote::quote;
use syn::parse::{Parse, ParseStream};
use syn::{parse_macro_input, LitStr, Token};

/// `pulsar_plugins::DOCUMENT_LIMIT`.
const LIMIT: u64 = 64 * 1024;

struct Input {
    descriptor: LitStr,
    key: LitStr,
}

impl Parse for Input {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let descriptor = input.parse()?;
        input.parse::<Token![,]>()?;
        Ok(Self {
            descriptor,
            key: input.parse()?,
        })
    }
}

#[expect(clippy::disallowed_methods)]
pub(crate) fn expand(input: TokenStream) -> TokenStream {
    let Input { descriptor, key } = parse_macro_input!(input as Input);
    let manifest = std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set");
    let file = Path::new(&manifest).join(descriptor.value());
    let source = std::fs::read_to_string(&file)
        .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", file.display()));
    let table: toml::Table = toml::from_str(&source)
        .unwrap_or_else(|error| panic!("cannot parse `{}`: {error}", file.display()));
    let key = key.value();
    let folder = file.parent().unwrap_or_else(|| Path::new("."));
    let named = table.get(&key).map(|value| {
        value
            .as_str()
            .unwrap_or_else(|| panic!("`{key}` in `{}` is not a string", file.display()))
            .to_owned()
    });
    let (path, document) = match named {
        Some(path) => {
            let document = folder.join(&path);
            (path, document)
        }
        // What Cargo found. A copy of the crate may lack a file outside it (a
        // game's SDK), so a missing one is no error.
        None => {
            let found = (key == "readme")
                .then(|| std::env::var("CARGO_PKG_README").ok())
                .flatten()
                .filter(|path| !path.is_empty() && Path::new(&manifest).join(path).is_file());
            let Some(path) = found else {
                return quote! { ::core::option::Option::None }.into();
            };
            let document = Path::new(&manifest).join(&path);
            (path, document)
        }
    };
    let size = std::fs::metadata(&document)
        .unwrap_or_else(|error| panic!("cannot read `{}`: {error}", document.display()))
        .len();
    assert!(
        size <= LIMIT,
        "`{}` is {size} bytes, and a plugin's {key} may be at most {LIMIT} (64 KB): shorten it",
        document.display()
    );
    let document = LitStr::new(&document.to_string_lossy(), descriptor.span());
    quote! {
        ::core::option::Option::Some((#path, include_str!(#document)))
    }
    .into()
}
