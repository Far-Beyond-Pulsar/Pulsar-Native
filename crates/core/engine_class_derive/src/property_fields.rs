//! `PropertyFields`: a class's properties by number, for those who use the
//! class without linking it (`pulsar_world_registry::class_access`).

use quote::quote;
use syn::Field;

/// The `PropertyFields` impl: the properties by number, this struct's own
/// first, then those of each `#[sub_props]` group.
pub(crate) fn property_fields_impl(
    input: &syn::DeriveInput,
    property_fields: &[&Field],
    sub_props_fields: &[&Field],
) -> proc_macro2::TokenStream {
    let name = &input.ident;
    let (impl_generics, ty_generics, where_clause) = input.generics.split_for_impl();
    let fields: Vec<_> = property_fields.iter().map(|field| &field.ident).collect();
    let types: Vec<_> = property_fields.iter().map(|field| &field.ty).collect();
    let names = fields
        .iter()
        .flat_map(|field| field.as_ref())
        .map(|field| field.to_string());
    let numbers: Vec<_> = (0..fields.len()).collect();
    let own = fields.len();
    let groups: Vec<_> = sub_props_fields.iter().map(|field| &field.ident).collect();
    let group_types: Vec<_> = sub_props_fields.iter().map(|field| &field.ty).collect();
    quote! {
        impl #impl_generics pulsar_world_registry::PropertyFields for #name #ty_generics #where_clause {
            const COUNT: usize =
                #own #(+ <#group_types as pulsar_world_registry::PropertyFields>::COUNT)*;

            fn property(name: &str) -> ::core::option::Option<(usize, ::core::any::TypeId)> {
                match name {
                    #(#names => return ::core::option::Option::Some(
                        (#numbers, ::core::any::TypeId::of::<#types>()),
                    ),)*
                    _ => {}
                }
                let _before = #own;
                #(
                    if let ::core::option::Option::Some((index, of)) =
                        <#group_types as pulsar_world_registry::PropertyFields>::property(name)
                    {
                        return ::core::option::Option::Some((_before + index, of));
                    }
                    let _before = _before
                        + <#group_types as pulsar_world_registry::PropertyFields>::COUNT;
                )*
                ::core::option::Option::None
            }

            fn field(&self, index: usize) -> ::core::option::Option<&dyn ::core::any::Any> {
                match index {
                    #(#numbers => return ::core::option::Option::Some(&self.#fields),)*
                    _ => {}
                }
                let _index = index - #own;
                #(
                    if _index < <#group_types as pulsar_world_registry::PropertyFields>::COUNT {
                        return pulsar_world_registry::PropertyFields::field(&self.#groups, _index);
                    }
                    let _index = _index
                        - <#group_types as pulsar_world_registry::PropertyFields>::COUNT;
                )*
                ::core::option::Option::None
            }

            fn field_mut(
                &mut self,
                index: usize,
            ) -> ::core::option::Option<&mut dyn ::core::any::Any> {
                match index {
                    #(#numbers => return ::core::option::Option::Some(&mut self.#fields),)*
                    _ => {}
                }
                let _index = index - #own;
                #(
                    if _index < <#group_types as pulsar_world_registry::PropertyFields>::COUNT {
                        return pulsar_world_registry::PropertyFields::field_mut(
                            &mut self.#groups,
                            _index,
                        );
                    }
                    let _index = _index
                        - <#group_types as pulsar_world_registry::PropertyFields>::COUNT;
                )*
                ::core::option::Option::None
            }
        }
    }
}
