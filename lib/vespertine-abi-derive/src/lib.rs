//! Derives for the vespertine-abi wire format.
//!
//! `Wire` generates `WireField::decode` from a type's own `repr(C)` layout.
//! `Invoke` generates `required_rights` and `extra_handles` from `#[rights]` and `#[handle]`.
//! The generated code names `crate::...`, so both derives are only for use inside vespertine-abi.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Ts;
use quote::quote;
use syn::punctuated::Punctuated;
use syn::{
    Attribute,
    Data,
    DeriveInput,
    Error,
    Field,
    Fields,
    Ident,
    Index,
    Path,
    Token,
    Variant,
    parse_macro_input,
};

/// Keep in sync with vespertine_abi::MAX_EXTRA_HANDLES.
const MAX_EXTRA_HANDLES: usize = 3;

#[proc_macro_derive(Wire, attributes(validate))]
pub fn derive_wire(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    wire(&input).unwrap_or_else(Error::into_compile_error).into()
}

#[proc_macro_derive(Invoke, attributes(rights, rights_with, handle))]
pub fn derive_invoke(input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    invoke(&input).unwrap_or_else(Error::into_compile_error).into()
}

fn find<'a>(attrs: &'a [Attribute], name: &str) -> Option<&'a Attribute> { attrs.iter().find(|a| a.path().is_ident(name)) }

fn variants(input: &DeriveInput) -> syn::Result<&Punctuated<Variant, Token![,]>> {
    match &input.data {
        Data::Enum(e) => Ok(&e.variants),
        _ => Err(Error::new_spanned(&input.ident, "only enums can be derived")),
    }
}

/// The tag integer: uN from #[repr(uN)] or #[repr(C, uN)].
/// A bare #[repr(C)] enum uses the C enum's int, which is 4 bytes on x86-64.
fn tag_type(input: &DeriveInput) -> syn::Result<Ident> {
    let mut found = None;
    let mut c = false;
    for attr in input.attrs.iter().filter(|a| a.path().is_ident("repr")) {
        attr.parse_nested_meta(|meta| {
            if ["u8", "u16", "u32", "u64"].iter().any(|t| meta.path.is_ident(t)) {
                found = meta.path.get_ident().cloned();
            } else if meta.path.is_ident("C") {
                c = true;
            }
            Ok(())
        })?;
    }
    match (found, c) {
        (Some(ty), _) => Ok(ty),
        (None, true) => Ok(Ident::new("u32", proc_macro2::Span::call_site())),
        (None, false) => Err(Error::new_spanned(&input.ident, "wire enums need #[repr(C)], #[repr(uN)] or #[repr(C, uN)]")),
    }
}

/// Decodes one field at `at + offset`. `#[validate(path)]` rejects the value unless `path(&value)` is true.
fn decode_field(field: &Field, offset: Ts) -> syn::Result<Ts> {
    let decode = quote!(crate::WireField::decode(bytes, at + #offset)?);
    let Some(attr) = find(&field.attrs, "validate") else {
        return Ok(decode);
    };
    let check: Path = attr.parse_args()?;
    Ok(quote!({
        let value = #decode;
        if !#check(&value) {
            return Err(crate::SysError::InvalidArgument);
        }
        value
    }))
}

/// `Self { a: .., b: .. }` or `Self(.., ..)`, decoding each field at its offset from `offset_path`.
/// `offset_path` is `Type` for a struct or `Type, Variant` for an enum variant, as offset_of! wants it.
fn build(constructor: Ts, fields: &Fields, ty: &Ident, variant: Option<&Ident>) -> syn::Result<Ts> {
    let prefix = match variant {
        Some(v) => quote!(#v.),
        None => quote!(),
    };
    Ok(match fields {
        Fields::Unit => constructor,
        Fields::Named(f) => {
            let inits = f
                .named
                .iter()
                .map(|f| {
                    let id = f.ident.as_ref().unwrap();
                    let value = decode_field(f, quote!(::core::mem::offset_of!(#ty, #prefix #id)))?;
                    Ok(quote!(#id: #value))
                })
                .collect::<syn::Result<Vec<_>>>()?;
            quote!(#constructor { #(#inits),* })
        },
        Fields::Unnamed(f) => {
            let inits = f
                .unnamed
                .iter()
                .enumerate()
                .map(|(i, f)| {
                    let idx = Index::from(i);
                    decode_field(f, quote!(::core::mem::offset_of!(#ty, #prefix #idx)))
                })
                .collect::<syn::Result<Vec<_>>>()?;
            quote!(#constructor(#(#inits),*))
        },
    })
}

fn wire(input: &DeriveInput) -> syn::Result<Ts> {
    let name = &input.ident;

    let body = match &input.data {
        Data::Struct(s) => {
            let value = build(quote!(Self), &s.fields, name, None)?;
            quote!(Ok(#value))
        },
        Data::Enum(_) => {
            let tag_ty = tag_type(input)?;
            // Same rule rustc uses: an explicit discriminant, else the previous one + 1.
            let mut next = quote!(0);
            let mut arms = Vec::new();
            for v in variants(input)? {
                let vname = &v.ident;
                let disc = match &v.discriminant {
                    Some((_, expr)) => quote!(#expr),
                    None => next.clone(),
                };
                next = quote!((#disc) + 1);
                let value = build(quote!(Self::#vname), &v.fields, name, Some(vname))?;
                arms.push(quote!(if tag == (#disc) { return Ok(#value); }));
            }
            quote! {
                let tag = <#tag_ty as crate::WireField>::decode(bytes, at)?;
                #(#arms)*
                Err(crate::SysError::InvalidArgument)
            }
        },
        Data::Union(_) => return Err(Error::new_spanned(name, "unions cannot be decoded")),
    };

    Ok(quote! {
        impl crate::WireField for #name {
            fn decode(bytes: &[u8], at: usize) -> ::core::result::Result<Self, crate::SysError> {
                #body
            }
        }
    })
}

/// #[rights(READ, WRITE)] -> AccessRights::new().union(READ).union(WRITE). #[rights()] means none.
fn rights_expr(attr: &Attribute) -> syn::Result<Ts> {
    let names: Punctuated<Ident, Token![,]> = attr.parse_args_with(Punctuated::parse_terminated)?;
    let names = names.iter();
    Ok(quote!(crate::AccessRights::new() #(.union(crate::AccessRights::#names))*))
}

fn invoke(input: &DeriveInput) -> syn::Result<Ts> {
    let name = &input.ident;
    let mut rights_arms = Vec::new();
    let mut handle_arms = Vec::new();

    for v in variants(input)? {
        let vname = &v.ident;

        if let Some(attr) = find(&v.attrs, "rights_with") {
            let func: syn::Path = attr.parse_args()?;
            let (pattern, args) = match &v.fields {
                Fields::Named(f) => {
                    let ids: Vec<_> = f.named.iter().map(|f| f.ident.clone().unwrap()).collect();
                    (quote!(Self::#vname { #(#ids),* }), quote!(#(#ids),*))
                },
                Fields::Unnamed(f) => {
                    let ids: Vec<_> = (0..f.unnamed.len()).map(|i| quote::format_ident!("f{i}")).collect();
                    (quote!(Self::#vname(#(#ids),*)), quote!(#(#ids),*))
                },
                Fields::Unit => (quote!(Self::#vname), quote!()),
            };
            rights_arms.push(quote!(#pattern => #func(#args)));
            handle_arms.push(quote!(Self::#vname { .. } => crate::ExtraHandles::new()));
            continue;
        }

        let Some(attr) = find(&v.attrs, "rights") else {
            match &v.fields {
                Fields::Unnamed(f) if f.unnamed.len() == 1 => {
                    rights_arms.push(quote!(Self::#vname(inner) => crate::Invoke::required_rights(inner)));
                    handle_arms.push(quote!(Self::#vname(inner) => crate::Invoke::extra_handles(inner)));
                    continue;
                },
                _ => return Err(Error::new_spanned(v, "needs #[rights(...)], or must wrap one interface enum")),
            }
        };

        let rights = rights_expr(attr)?;
        rights_arms.push(quote!(Self::#vname { .. } => #rights));

        let mut binds = Vec::new();
        let mut pushes = Vec::new();
        if let Fields::Named(f) = &v.fields {
            for field in &f.named {
                if let Some(h) = find(&field.attrs, "handle") {
                    let id = field.ident.as_ref().unwrap();
                    let r = rights_expr(h)?;
                    pushes.push(quote!(h.push(*#id, #r);));
                    binds.push(id);
                }
            }
        }
        if pushes.len() > MAX_EXTRA_HANDLES {
            return Err(Error::new_spanned(v, "too many #[handle] fields; raise MAX_EXTRA_HANDLES"));
        }
        handle_arms.push(quote! {
            Self::#vname { #(#binds,)* .. } => {
                #[allow(unused_mut)]
                let mut h = crate::ExtraHandles::new();
                #(#pushes)*
                h
            }
        });
    }

    Ok(quote! {
        impl crate::Invoke for #name {
            fn required_rights(&self) -> crate::AccessRights {
                match self { #(#rights_arms,)* }
            }
            fn extra_handles(&self) -> crate::ExtraHandles {
                match self { #(#handle_arms,)* }
            }
        }
    })
}
