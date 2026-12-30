//! `#[register_world_component]` / `#[world_component]`: wiring a component
//! into the `World` storage bridge. Entry points: [`expand`] (both macros;
//! `submit` picks whether the registration is submitted here).

use proc_macro::TokenStream;
use quote::quote;
use syn::ItemImpl;

/// `#[register_world_component]`'s optional arguments:
///
/// - `decode = path` -- `fn(&serde_json::Value) -> Result<Self, String>`.
///   The JSON boundary decoder for this class, replacing the generated
///   `serde_json::from_value`. For a class whose file shape has legacy
///   variants (`LightComponent`'s flat intensity) or that loads asset data
///   its serialized form only references (`StaticMeshComponent`'s mesh
///   file). Decoding is the only class-specific step of hydration: the
///   decoded value is inserted through SceneDB's erased insert, with every
///   normal write hook.
/// - `remove = path` -- `fn(&mut pulsar_scenedb::World,
///   pulsar_scenedb::Entity)`, replacing the generated
///   `world.remove::<Self>(entity)`.
/// - `property_written = path` -- `fn(&mut Self, Option<&str>)`, run under
///   the same write guard right after a reflected property setter
///   (`Some(name)`) or method (`None`), so the class can re-establish data it
///   derives from its own fields. Generated as a no-op. Never a GPU refresh:
///   GPU rows, including the generated `#[gpu]` companion, follow every write
///   through SceneDB's own mirror dispatch.
///
/// Each `path` is used directly as a function pointer (or wrapped by a
/// one-line generated adapter), so a signature mismatch is an ordinary
/// compile error at the registration.
pub(crate) struct RegisterWorldComponentArgs {
    decode: Option<syn::Path>,
    custom_remove: Option<syn::Path>,
    property_written: Option<syn::Path>,
    carry_over: Option<syn::Path>,
}

impl syn::parse::Parse for RegisterWorldComponentArgs {
    fn parse(input: syn::parse::ParseStream) -> syn::Result<Self> {
        let mut args = RegisterWorldComponentArgs {
            decode: None,
            custom_remove: None,
            property_written: None,
            carry_over: None,
        };
        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            let _: syn::Token![=] = input.parse()?;
            let slot = match key.to_string().as_str() {
                "decode" => &mut args.decode,
                "remove" => &mut args.custom_remove,
                "property_written" => &mut args.property_written,
                "carry_over" => &mut args.carry_over,
                other => {
                    return Err(syn::Error::new(
                        key.span(),
                        format!(
                            "unknown #[register_world_component] option `{other}` (expected `decode`, `remove`, `property_written`, or `carry_over`)"
                        ),
                    ));
                }
            };
            *slot = Some(input.parse()?);
            if input.peek(syn::Token![,]) {
                input.parse::<syn::Token![,]>()?;
            } else {
                break;
            }
        }
        Ok(args)
    }
}

pub(crate) fn expand(attr: TokenStream, item: TokenStream, submit: bool) -> TokenStream {
    match expand_world_component(attr, item, submit) {
        Ok(tokens) => tokens.into(),
        Err(error) => error.to_compile_error().into(),
    }
}

/// The generated function names a component's registration points at.
struct ComponentFnNames {
    default: syn::Ident,
    decode: syn::Ident,
    clone: syn::Ident,
    remove: syn::Ident,
    get: syn::Ident,
    get_mut: syn::Ident,
    property_written: syn::Ident,
    carry_over: syn::Ident,
}

impl ComponentFnNames {
    fn new(class: &syn::Ident) -> Self {
        Self {
            default: quote::format_ident!("__pulsar_world_default_{}", class),
            decode: quote::format_ident!("__pulsar_world_decode_{}", class),
            clone: quote::format_ident!("__pulsar_world_clone_{}", class),
            remove: quote::format_ident!("__pulsar_world_remove_{}", class),
            get: quote::format_ident!("__pulsar_world_get_engine_class_{}", class),
            get_mut: quote::format_ident!("__pulsar_world_get_engine_class_mut_{}", class),
            property_written: quote::format_ident!("__pulsar_world_property_written_{}", class),
            carry_over: quote::format_ident!("__pulsar_world_carry_over_{}", class),
        }
    }
}

/// The parts of the generated functions that the macro's optional arguments
/// replace.
struct ComponentHooks {
    decode_expr: proc_macro2::TokenStream,
    remove_fn_def: proc_macro2::TokenStream,
    remove_fn_ref: proc_macro2::TokenStream,
    property_written_body: proc_macro2::TokenStream,
    carry_over_def: proc_macro2::TokenStream,
    carry_over_ref: proc_macro2::TokenStream,
}

fn expand_world_component(
    attr: TokenStream,
    item: TokenStream,
    submit: bool,
) -> syn::Result<proc_macro2::TokenStream> {
    let args = if attr.is_empty() {
        RegisterWorldComponentArgs {
            decode: None,
            custom_remove: None,
            property_written: None,
            carry_over: None,
        }
    } else {
        syn::parse::<RegisterWorldComponentArgs>(attr)?
    };

    let mut impl_block = syn::parse::<ItemImpl>(item)?;

    if !impl_block.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(
            &impl_block.generics,
            "#[register_world_component] does not support generic impl blocks",
        ));
    }

    if impl_block.trait_.is_some() {
        return Err(syn::Error::new_spanned(
            &impl_block.self_ty,
            "#[register_world_component] goes on an inherent `impl Type {}` block",
        ));
    }

    let event_source_method = take_event_source_method(&mut impl_block)?;

    let self_ty = &impl_block.self_ty;
    let Some(self_ty_ident) = (match &**self_ty {
        syn::Type::Path(type_path) => type_path.path.segments.last().map(|s| &s.ident),
        _ => None,
    }) else {
        return Err(syn::Error::new_spanned(
            self_ty,
            "#[register_world_component] requires a simple named type (no generics, no qualified paths)",
        ));
    };
    let class_name = syn::LitStr::new(&self_ty_ident.to_string(), self_ty_ident.span());
    let names = ComponentFnNames::new(self_ty_ident);
    let hooks = component_hooks(&args, self_ty, &names);
    let functions = component_functions(self_ty, &names, &hooks);
    let registration = registration_impls(self_ty, &class_name, &names, &hooks);

    let submission = if submit {
        quote! {
            // The engine's own class: its origin is the engine's
            // (`pulsar_plugins::engine_origin!()`), always registered.
            pulsar_world_registry::inventory::submit! {
                pulsar_world_registry::WorldComponentRegistration {
                    origin: ::core::concat!("engine:", ::core::env!("CARGO_PKG_NAME")),
                    ..<#self_ty>::PULSAR_WORLD_COMPONENT
                }
            }
        }
    } else {
        quote! {}
    };

    let event_source_submission = match &event_source_method {
        Some(method) => quote! {
            pulsar_world_registry::inventory::submit! {
                pulsar_world_registry::ComponentEventSourceRegistration {
                    class_name: stringify!(#self_ty_ident),
                    events: |data| match ::pulsar_world_registry::decode_json::<#self_ty>(data) {
                        Ok(value) => value.#method(),
                        Err(_) => ::std::vec::Vec::new(),
                    },
                }
            }
        },
        None => quote! {},
    };

    Ok(quote! {
        #functions

        #registration

        #submission

        #event_source_submission

        #impl_block
    })
}

/// `#[bp_event_source] fn name(&self) -> Vec<DynamicEvent>`: the events this
/// component's own values add for scripts (see `pulsar_world_registry::
/// ComponentEventSourceRegistration`). The marker is consumed here, and at
/// most one method may carry it.
fn take_event_source_method(impl_block: &mut ItemImpl) -> syn::Result<Option<syn::Ident>> {
    let mut event_source_method: Option<syn::Ident> = None;
    for item in &mut impl_block.items {
        let syn::ImplItem::Fn(method) = item else {
            continue;
        };
        let before = method.attrs.len();
        method
            .attrs
            .retain(|attr| !attr.path().is_ident("bp_event_source"));
        if method.attrs.len() == before {
            continue;
        }
        let takes_shared_self = matches!(
            method.sig.receiver(),
            Some(receiver) if receiver.reference.is_some() && receiver.mutability.is_none()
        ) && method.sig.inputs.len() == 1;
        if !takes_shared_self || event_source_method.is_some() {
            return Err(syn::Error::new_spanned(
                &method.sig,
                "`#[bp_event_source]` goes on one method taking only `&self` and returning \
                 `Vec<pulsar_world_registry::DynamicEvent>`",
            ));
        }
        event_source_method = Some(method.sig.ident.clone());
    }
    Ok(event_source_method)
}

/// Resolves the optional `decode`, `remove` and `property_written` arguments
/// against the generated defaults.
fn component_hooks(
    args: &RegisterWorldComponentArgs,
    self_ty: &syn::Type,
    names: &ComponentFnNames,
) -> ComponentHooks {
    let decode_expr = match &args.decode {
        Some(custom) => quote! { #custom(data)? },
        None => quote! {
            ::pulsar_world_registry::decode_json::<#self_ty>(data)?
        },
    };

    let remove_fn_name = &names.remove;
    let (remove_fn_def, remove_fn_ref) = match &args.custom_remove {
        None => (
            quote! {
                #[doc(hidden)]
                #[allow(non_snake_case)]
                fn #remove_fn_name(world: &mut pulsar_scenedb::World, entity: pulsar_scenedb::Entity) {
                    let _ = world.remove::<#self_ty>(entity);
                }
            },
            quote! { #remove_fn_name },
        ),
        Some(custom) => (quote! {}, quote! { #custom }),
    };

    let property_written_body = match &args.property_written {
        Some(custom) => quote! {
            if let Some(value) = value.as_any_mut().downcast_mut::<#self_ty>() {
                #custom(value, property);
            }
        },
        None => quote! {
            let _ = (value, property);
        },
    };
    let carry_over_fn_name = &names.carry_over;
    let (carry_over_def, carry_over_ref) = match &args.carry_over {
        None => (quote! {}, quote! { ::core::option::Option::None }),
        Some(custom) => (
            quote! {
                #[doc(hidden)]
                #[allow(non_snake_case)]
                fn #carry_over_fn_name(
                    previous: &dyn ::std::any::Any,
                    next: &mut dyn ::std::any::Any,
                ) {
                    if let (Some(previous), Some(next)) = (
                        previous.downcast_ref::<#self_ty>(),
                        next.downcast_mut::<#self_ty>(),
                    ) {
                        #custom(previous, next);
                    }
                }
            },
            quote! { ::core::option::Option::Some(#carry_over_fn_name) },
        ),
    };
    ComponentHooks {
        decode_expr,
        remove_fn_def,
        remove_fn_ref,
        property_written_body,
        carry_over_def,
        carry_over_ref,
    }
}

/// The hidden free functions the registration's function pointers name:
/// default, decode, clone, property-written, and the live `World` accessors.
fn component_functions(
    self_ty: &syn::Type,
    names: &ComponentFnNames,
    hooks: &ComponentHooks,
) -> proc_macro2::TokenStream {
    let ComponentFnNames {
        default: default_fn_name,
        decode: decode_fn_name,
        clone: clone_fn_name,
        get: get_fn_name,
        get_mut: get_mut_fn_name,
        property_written: property_written_fn_name,
        ..
    } = names;
    let ComponentHooks {
        decode_expr,
        remove_fn_def,
        property_written_body,
        carry_over_def,
        ..
    } = hooks;
    quote! {
        #remove_fn_def

        #carry_over_def

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #default_fn_name() -> ::std::boxed::Box<dyn ::std::any::Any + Send + Sync> {
            ::std::boxed::Box::new(<#self_ty as ::core::default::Default>::default())
        }

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #decode_fn_name(
            data: &::serde_json::Value,
        ) -> ::std::result::Result<::std::boxed::Box<dyn ::std::any::Any + Send + Sync>, ::std::string::String> {
            let value: #self_ty = #decode_expr;
            Ok(::std::boxed::Box::new(value))
        }

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #clone_fn_name(
            value: &dyn ::std::any::Any,
        ) -> ::std::option::Option<::std::boxed::Box<dyn ::std::any::Any + Send + Sync>> {
            value
                .downcast_ref::<#self_ty>()
                .map(|value| ::std::boxed::Box::new(::core::clone::Clone::clone(value))
                    as ::std::boxed::Box<dyn ::std::any::Any + Send + Sync>)
        }

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #property_written_fn_name(
            value: &mut dyn pulsar_reflection::EngineClass,
            property: ::std::option::Option<&str>,
        ) {
            #property_written_body
        }

        // Direct live access to the real `World`-resident value as `&(mut)
        // dyn EngineClass` -- the properties panel's read and edit paths.
        // No JSON, no throwaway instance.
        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #get_fn_name(
            world: &pulsar_scenedb::World,
            entity: pulsar_scenedb::Entity,
        ) -> Option<&dyn pulsar_reflection::EngineClass> {
            world
                .get::<#self_ty>(entity)
                .map(|component| component as &dyn pulsar_reflection::EngineClass)
        }

        #[doc(hidden)]
        #[allow(non_snake_case)]
        fn #get_mut_fn_name(
            world: &mut pulsar_scenedb::World,
            entity: pulsar_scenedb::Entity,
        ) -> Option<pulsar_world_registry::EngineClassMut<'_>> {
            // A guard, not a bare `&mut`: SceneDB's write hooks (GPU mirror,
            // change tracker, journals, object subscriptions) fire when it drops,
            // after the edit, and only if it was written through.
            pulsar_world_registry::EngineClassMut::of::<#self_ty>(world, entity)
        }
    }
}

/// The `PULSAR_WORLD_COMPONENT` constant and the `WorldComponentClass` impl.
fn registration_impls(
    self_ty: &syn::Type,
    class_name: &syn::LitStr,
    names: &ComponentFnNames,
    hooks: &ComponentHooks,
) -> proc_macro2::TokenStream {
    let ComponentFnNames {
        default: default_fn_name,
        decode: decode_fn_name,
        clone: clone_fn_name,
        get: get_fn_name,
        get_mut: get_mut_fn_name,
        property_written: property_written_fn_name,
        ..
    } = names;
    let remove_fn_ref = &hooks.remove_fn_ref;
    let carry_over_ref = &hooks.carry_over_ref;
    quote! {
        impl #self_ty {
            /// This class's `World` registration (`#[world_component]`):
            /// what the plugin's root adds through its builder
            /// (`p.components().class::<Self>(spec)`, which sets the
            /// origin, requirements and presentation).
            #[doc(hidden)]
            pub const PULSAR_WORLD_COMPONENT: pulsar_world_registry::WorldComponentRegistration =
            pulsar_world_registry::WorldComponentRegistration {
                origin: ::core::env!("CARGO_PKG_NAME"),
                class_name: #class_name,
                component_type: pulsar_scenedb::component_id::<#self_ty>,
                default_value: #default_fn_name,
                decode: #decode_fn_name,
                clone_value: #clone_fn_name,
                value_as_engine_class: pulsar_world_registry::values::erased::as_engine_class::<#self_ty>,
                value_as_engine_class_mut: pulsar_world_registry::values::erased::as_engine_class_mut::<#self_ty>,
                register_erased: pulsar_scenedb::register_component::<#self_ty>,
                remove: #remove_fn_ref,
                get_as_engine_class: #get_fn_name,
                get_as_engine_class_mut: #get_mut_fn_name,
                property_written: #property_written_fn_name,
                properties: pulsar_world_registry::PropertyAccess::of::<#self_ty>(),
                carry_over: #carry_over_ref,
                requires: &[],
                presentation: pulsar_world_registry::Presentation::Component,
                schema: &<#self_ty as pulsar_world_registry::Versioned>::SCHEMA,
            };
        }

        impl pulsar_world_registry::WorldComponentClass for #self_ty {
            const REGISTRATION: pulsar_world_registry::WorldComponentRegistration =
                <#self_ty>::PULSAR_WORLD_COMPONENT;
        }
    }
}
