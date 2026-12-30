//! The class's saved shape and its history, as a `pulsar_world_registry::Schema`.
//!
//! `#[engine_class(version = N)]` (stamped as `#[engine_class_version(N)]`),
//! `#[removed("name", in = N)]` and `#[upgrade(from = N, with = path)]` on the
//! struct; `#[was("old", until = N)]` and `#[added(in = N)]` on a field.
//! Entry point: [`schema_impl`].

use proc_macro2::{Span, TokenStream};
use quote::quote;
use syn::{Data, DeriveInput, Fields, LitInt, LitStr, Token, parse::ParseStream};

use crate::field_attrs::has_sub_props_attr;

/// One change, in the order a version's changes apply.
struct Step {
    to: u32,
    rank: u8,
    change: TokenStream,
}

pub(crate) fn schema_impl(input: &DeriveInput) -> syn::Result<TokenStream> {
    let name = &input.ident;
    let Data::Struct(data) = &input.data else {
        return Ok(TokenStream::new());
    };
    let Fields::Named(fields) = &data.fields else {
        return Ok(TokenStream::new());
    };

    let mut declared = None;
    for attr in &input.attrs {
        if attr.path().is_ident("engine_class_version") {
            let literal: LitInt = attr.parse_args()?;
            let version: u32 = literal.base10_parse()?;
            if version == 0 {
                return Err(syn::Error::new_spanned(literal, "versions start at 1"));
            }
            declared = Some(version);
        }
    }
    let version = declared.unwrap_or(1);

    let mut steps = Vec::new();
    for attr in &input.attrs {
        if attr.path().is_ident("removed") {
            let (field, to) = attr.parse_args_with(|input: ParseStream| {
                let field: LitStr = input.parse()?;
                input.parse::<Token![,]>()?;
                input.parse::<Token![in]>()?;
                input.parse::<Token![=]>()?;
                Ok((field, input.parse::<LitInt>()?))
            })?;
            steps.push(Step {
                to: version_in(&to, 2, version)?,
                rank: 0,
                change: quote! { pulsar_world_registry::schema::Change::Removed(#field) },
            });
        } else if attr.path().is_ident("upgrade") {
            let (from, path) = attr.parse_args_with(|input: ParseStream| {
                expect_ident(input, "from")?;
                let from: LitInt = input.parse()?;
                input.parse::<Token![,]>()?;
                expect_ident(input, "with")?;
                Ok((from, input.parse::<syn::Path>()?))
            })?;
            steps.push(Step {
                to: version_in(&from, 1, version.saturating_sub(1))? + 1,
                rank: 3,
                change: quote! { pulsar_world_registry::schema::Change::Upgrade(#path) },
            });
        }
    }

    let mut saved = Vec::new();
    for field in &fields.named {
        let ident = field.ident.as_ref().expect("named fields have identifiers");
        let serde = serde_field(field);
        let field_name = serde
            .rename
            .unwrap_or_else(|| ident.to_string().trim_start_matches("r#").to_string());
        for attr in &field.attrs {
            if attr.path().is_ident("was") {
                let (old, until) = attr.parse_args_with(|input: ParseStream| {
                    let old: LitStr = input.parse()?;
                    input.parse::<Token![,]>()?;
                    expect_ident(input, "until")?;
                    Ok((old, input.parse::<LitInt>()?))
                })?;
                steps.push(Step {
                    to: version_in(&until, 1, version.saturating_sub(1))? + 1,
                    rank: 1,
                    change: quote! {
                        pulsar_world_registry::schema::Change::Renamed { from: #old, to: #field_name }
                    },
                });
            } else if attr.path().is_ident("added") {
                let to = attr.parse_args_with(|input: ParseStream| {
                    input.parse::<Token![in]>()?;
                    input.parse::<Token![=]>()?;
                    input.parse::<LitInt>()
                })?;
                steps.push(Step {
                    to: version_in(&to, 2, version)?,
                    rank: 2,
                    change: quote! { pulsar_world_registry::schema::Change::Added(#field_name) },
                });
            }
        }
        if serde.skip {
            continue;
        }
        let ty = &field.ty;
        let ty_name = quote!(#ty).to_string().replace(' ', "");
        let nested = if has_sub_props_attr(field) {
            quote! { <#ty as pulsar_world_registry::Versioned>::SCHEMA.fields }
        } else {
            quote! { &[] }
        };
        let cfg = field
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("cfg"));
        saved.push(quote! {
            #(#cfg)*
            pulsar_world_registry::schema::Field {
                name: #field_name,
                ty: #ty_name,
                nested: #nested,
            }
        });
    }

    if declared.is_none() && !steps.is_empty() {
        return Err(syn::Error::new(
            Span::call_site(),
            "history needs the class's version: #[engine_class(version = N, ..)]",
        ));
    }

    steps.sort_by_key(|step| (step.to, step.rank));
    let steps = steps.iter().map(|Step { to, change, .. }| {
        quote! { pulsar_world_registry::schema::Step { to: #to, change: #change } }
    });
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    Ok(quote! {
        impl #impl_generics pulsar_world_registry::Versioned for #name #ty_generics #where_clause {
            const SCHEMA: pulsar_world_registry::Schema = pulsar_world_registry::Schema {
                version: #version,
                steps: &[#(#steps),*],
                fields: &[#(#saved),*],
            };
        }
    })
}

/// `literal`'s value, which must be in `low..=high`.
fn version_in(literal: &LitInt, low: u32, high: u32) -> syn::Result<u32> {
    let value: u32 = literal.base10_parse()?;
    if value < low || value > high {
        return Err(syn::Error::new_spanned(
            literal,
            format!(
                "this change needs a version from {low} to {high}; raise \
                 #[engine_class(version = N)] with it"
            ),
        ));
    }
    Ok(value)
}

/// `<word> =`.
fn expect_ident(input: ParseStream, word: &str) -> syn::Result<()> {
    let ident: syn::Ident = input.parse()?;
    if ident != word {
        return Err(syn::Error::new_spanned(ident, format!("expected `{word}`")));
    }
    input.parse::<Token![=]>()?;
    Ok(())
}

/// What a field's `#[serde(..)]` says about its saved name.
#[derive(Default)]
struct SerdeField {
    skip: bool,
    rename: Option<String>,
}

fn serde_field(field: &syn::Field) -> SerdeField {
    let mut serde = SerdeField::default();
    for attr in field.attrs.iter().filter(|a| a.path().is_ident("serde")) {
        // Errors are serde's to report.
        let _ = attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("skip") {
                serde.skip = true;
            } else if meta.path.is_ident("rename") && meta.input.peek(Token![=]) {
                serde.rename = Some(meta.value()?.parse::<LitStr>()?.value());
            } else if meta.input.peek(Token![=]) {
                meta.value()?.parse::<syn::Expr>()?;
            } else if meta.input.peek(syn::token::Paren) {
                meta.input.parse::<proc_macro2::Group>()?;
            }
            Ok(())
        });
    }
    serde
}
