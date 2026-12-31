//! `#[pulsar::class]`: a struct into a class of the engine written in Rust
//! (`pulsar_game::class` explains the model). It emits
//!
//! - the struct as a component (`#[engine_class]` plus its `World`
//!   registration): `#[property]` fields are reflected and saved, the other
//!   fields are state that starts from `Default`;
//! - the component's lifecycle, forwarding to the struct's `Class` methods;
//! - a `CodeClass`, from which the class is defined.

use proc_macro::TokenStream;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{parse_quote, Expr, Fields, ItemStruct, Lit, LitStr, Meta, Path, Token};

#[derive(Default)]
struct Args {
    requires: Vec<Path>,
    renamed_from: Option<LitStr>,
    category: Option<LitStr>,
    manual_default: bool,
}

fn string(expr: &Expr) -> syn::Result<LitStr> {
    match expr {
        Expr::Lit(expr) => match &expr.lit {
            Lit::Str(text) => Ok(text.clone()),
            other => Err(syn::Error::new_spanned(other, "expected a string")),
        },
        other => Err(syn::Error::new_spanned(other, "expected a string")),
    }
}

fn parse_args(metas: Punctuated<Meta, Token![,]>) -> syn::Result<Args> {
    let mut args = Args::default();
    for meta in metas {
        match &meta {
            Meta::List(list) if list.path.is_ident("requires") => {
                args.requires
                    .extend(list.parse_args_with(Punctuated::<Path, Token![,]>::parse_terminated)?);
            }
            Meta::NameValue(pair) if pair.path.is_ident("renamed_from") => {
                args.renamed_from = Some(string(&pair.value)?);
            }
            Meta::NameValue(pair) if pair.path.is_ident("category") => {
                args.category = Some(string(&pair.value)?);
            }
            Meta::Path(path) if path.is_ident("manual_default") => args.manual_default = true,
            other => {
                return Err(syn::Error::new_spanned(
                    other,
                    "expected `requires(SomeComponent)`, `renamed_from = \"..\"`, `category = \"..\"` \
                     or `manual_default`",
                ));
            }
        }
    }
    Ok(args)
}

pub fn class(attr: TokenStream, item: TokenStream) -> TokenStream {
    let metas = syn::parse_macro_input!(attr with Punctuated::<Meta, Token![,]>::parse_terminated);
    let item = syn::parse_macro_input!(item as ItemStruct);
    parse_args(metas)
        .and_then(|args| expand(args, item))
        .unwrap_or_else(syn::Error::into_compile_error)
        .into()
}

fn expand(args: Args, mut item: ItemStruct) -> syn::Result<proc_macro2::TokenStream> {
    if !item.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &item.generics,
            "a class cannot be generic",
        ));
    }
    let Fields::Named(fields) = &mut item.fields else {
        return Err(syn::Error::new_spanned(
            &item.ident,
            "a class is a struct with named fields (`struct Door { .. }`)",
        ));
    };
    // What is not a property is state: never written to a level.
    for field in &mut fields.named {
        if !field.attrs.iter().any(|a| a.path().is_ident("property")) {
            field.attrs.push(parse_quote!(#[serde(skip)]));
        }
    }

    let ident = &item.ident;
    let name = ident.to_string();
    let identity = args
        .renamed_from
        .map_or_else(|| name.clone(), |from| from.value());
    let category = args
        .category
        .map_or_else(|| "Classes".to_owned(), |category| category.value());
    let default = (!args.manual_default).then(|| quote!(default,));
    let requires = &args.requires;

    Ok(quote! {
        #[::engine_class_derive::engine_class(
            category = #category,
            #default
            clone,
            debug,
            serialize,
            deserialize
        )]
        #[serde(default)]
        #item

        #[::engine_class_derive::register_world_component]
        impl #ident {}

        const _: () = {
            use ::pulsar_game::class::__private::{
                inventory, ActorCx, ActorTable, EngineActor, EngineClass, Entity, World, WorldActor,
            };

            impl WorldActor for #ident {
                fn begin_play(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity) {
                    ::pulsar_game::class::begin_play::<Self>(world, cx, instance)
                }

                fn tick(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity, delta: f32) {
                    ::pulsar_game::class::tick::<Self>(world, cx, instance, delta)
                }

                fn end_play(world: &mut World, cx: &mut ActorCx<'_>) {
                    ::pulsar_game::class::end_play::<Self>(world, cx)
                }
            }

            fn table() -> ActorTable {
                ActorTable::of_world::<#ident>()
            }

            inventory::submit! {
                EngineActor { class_name: #name, table }
            }
            inventory::submit! {
                ::pulsar_game::class::CodeClass {
                    name: #name,
                    identity: #identity,
                    // By type, so a wrong name does not compile; stored by name.
                    requires: &[#(<#requires as EngineClass>::class_name),*],
                    module: module_path!(),
                    place: concat!(file!(), ":", line!()),
                }
            }
        };
    })
}
