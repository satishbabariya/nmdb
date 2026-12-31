//! `#[derive(Model)]` of the crate `nmdb`. Its documentation is there.

use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote, quote_spanned};
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, Attribute, Data, DeriveInput, Error, Field, Fields, GenericArgument, Ident, LitStr,
    PathArguments, Result, Type, Visibility,
};

#[proc_macro_derive(Model, attributes(model, key, index, full_text, name))]
pub fn derive_model(input: proc_macro::TokenStream) -> proc_macro::TokenStream {
    let input = parse_macro_input!(input as DeriveInput);
    model(&input).unwrap_or_else(|error| error.to_compile_error()).into()
}

/// A field of the struct.
struct Property<'a> {
    ident: &'a Ident,
    ty: &'a Type,
    vis: &'a Visibility,
    docs: Vec<&'a Attribute>,
    /// The name in the file
    name: String,
    is_key: bool,
    is_indexed: bool,
    is_full_text: bool,
}

/// The text of `#[name = "..."]`.
fn text_of(attribute: &Attribute) -> Result<String> {
    let value = &attribute.meta.require_name_value()?.value;
    let syn::Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(text), .. }) = value else {
        return Err(Error::new(value.span(), "this must be a text, as in #[name = \"...\"]"));
    };
    if text.value().is_empty() {
        return Err(Error::new(text.span(), "a name cannot be empty"));
    }
    Ok(text.value())
}

impl<'a> Property<'a> {
    fn new(field: &'a Field) -> Result<Self> {
        let ident = field.ident.as_ref().expect("the fields have names");
        let mut property = Property {
            ident,
            ty: &field.ty,
            vis: &field.vis,
            docs: Vec::new(),
            name: ident.to_string().trim_start_matches("r#").to_owned(),
            is_key: false,
            is_indexed: false,
            is_full_text: false,
        };
        for attribute in &field.attrs {
            let path = attribute.path();
            if path.is_ident("doc") {
                property.docs.push(attribute);
            } else if path.is_ident("name") {
                property.name = text_of(attribute)?;
            } else if path.is_ident("key") {
                attribute.meta.require_path_only()?;
                property.is_key = true;
            } else if path.is_ident("index") {
                attribute.meta.require_path_only()?;
                property.is_indexed = true;
            } else if path.is_ident("full_text") {
                attribute.meta.require_path_only()?;
                property.is_full_text = true;
            } else if path.is_ident("model") {
                return Err(Error::new(attribute.span(), "this is for the struct and not for a field"));
            }
        }
        if property.is_indexed && property.is_full_text {
            return Err(Error::new(ident.span(), "a field can have one index: #[index] or #[full_text]"));
        }
        if property.is_key && (property.is_indexed || property.is_full_text) {
            return Err(Error::new(ident.span(), "a key has an index already"));
        }
        Ok(property)
    }

    /// The collection for changes that a field has, by the name of its type: `Vec`, but not `Vec<u8>`, `BTreeSet` or `BTreeMap`.
    fn collection(&self) -> Option<(TokenStream, &Type, Ident)> {
        let Type::Path(path) = self.ty else { return None };
        let last = path.path.segments.last()?;
        let PathArguments::AngleBracketed(arguments) = &last.arguments else { return None };
        let element = arguments.args.iter().rev().find_map(|argument| match argument {
            GenericArgument::Type(ty) => Some(ty),
            _ => None,
        })?;
        let is_byte = matches!(element, Type::Path(path) if path.path.is_ident("u8"));
        let (collection, open) = match last.ident.to_string().as_str() {
            "Vec" if !is_byte => (quote!(ListMut), "list"),
            "BTreeSet" => (quote!(SetMut), "set_of"),
            "BTreeMap" => (quote!(MapMut), "dictionary"),
            _ => return None,
        };
        Some((collection, element, Ident::new(open, Span::call_site())))
    }
}

fn model(input: &DeriveInput) -> Result<TokenStream> {
    let ident = &input.ident;
    let vis = &input.vis;
    let Data::Struct(data) = &input.data else {
        return Err(Error::new(ident.span(), "only a struct can be a model"));
    };
    let Fields::Named(fields) = &data.fields else {
        return Err(Error::new(ident.span(), "the fields of a model must have names"));
    };
    if !input.generics.params.is_empty() {
        return Err(Error::new(input.generics.span(), "a model cannot have parameters"));
    }
    let mut class = ident.to_string();
    let mut is_embedded = false;
    for attribute in &input.attrs {
        if attribute.path().is_ident("name") {
            class = text_of(attribute)?;
        } else if attribute.path().is_ident("model") {
            attribute.parse_nested_meta(|meta| {
                if !meta.path.is_ident("embedded") {
                    return Err(meta.error("only #[model(embedded)] is known"));
                }
                is_embedded = true;
                Ok(())
            })?;
        }
    }
    // The limit of the file, where the name of the table is `class_` and this.
    if class.len() > 57 {
        return Err(Error::new(
            ident.span(),
            "the name of a class can have 57 bytes. #[name = \"...\"] gives it another one",
        ));
    }
    let properties = fields.named.iter().map(Property::new).collect::<Result<Vec<_>>>()?;
    for (index, property) in properties.iter().enumerate() {
        let field = property.ident.to_string();
        if matches!(field.as_str(), "load" | "dynamic" | "dynamic_mut") || (field == "key" && !is_embedded) {
            return Err(Error::new(
                property.ident.span(),
                format!("objects have a function `{field}`. Give the field another name, and #[name = \"{field}\"] for the file"),
            ));
        }
        if property.name.len() > 63 {
            return Err(Error::new(
                property.ident.span(),
                "the name of a property can have 63 bytes. #[name = \"...\"] gives another one",
            ));
        }
        if properties[..index].iter().any(|other| other.name == property.name) {
            return Err(Error::new(
                property.ident.span(),
                format!("two fields have the name {:?} in the file", property.name),
            ));
        }
    }
    let mut keys = properties.iter().filter(|property| property.is_key);
    let key = keys.next();
    if let Some(second) = keys.next() {
        return Err(Error::new(second.ident.span(), "a model can have one key"));
    }
    if let (Some(key), true) = (key, is_embedded) {
        return Err(Error::new(key.ident.span(), "a part of another object cannot have a key"));
    }

    let (read, change, columns) =
        (format_ident!("{ident}Ref"), format_ident!("{ident}Mut"), format_ident!("{ident}Fields"));
    let nmdb = quote!(::nmdb::__private);
    let others = || properties.iter().filter(|property| !property.is_key);

    // An error about the type of a field must be at that field.
    let as_field = |property: &Property| {
        let ty = property.ty;
        quote_spanned!(ty.span()=> <#ty as #nmdb::Field>)
    };
    let class_properties = others().map(|property| {
        let (field, name) = (as_field(property), &property.name);
        let index = if property.is_indexed {
            quote!(.indexed())
        } else if property.is_full_text {
            quote!(.full_text())
        } else {
            quote!()
        };
        quote!(.property(#field::property(#name, models)#index))
    });
    let class_key = key.map(|key| {
        let (ty, name) = (key.ty, &key.name);
        quote_spanned!(ty.span()=> .key(<#ty as #nmdb::Element>::property(#name, models)))
    });
    let embedded = is_embedded.then(|| quote!(.embedded()));
    let field_columns = properties.iter().map(|property| {
        let Property { ident, ty, vis, docs, .. } = property;
        quote!(#(#docs)* #vis #ident: #nmdb::Column<#ty>)
    });
    let new_columns = properties.iter().map(|property| {
        let (ident, name) = (property.ident, &property.name);
        quote!(#ident: #nmdb::Column::new(prefix, #name))
    });
    let loads = properties.iter().map(|property| {
        let (ident, field) = (property.ident, as_field(property));
        quote!(#ident: #field::load(object.#ident()?)?)
    });
    let stores = others().map(|property| {
        let (ident, field, name) = (property.ident, as_field(property), &property.name);
        quote!(#field::write(object, #name, #field::as_write(&self.#ident))?;)
    });
    let getters = properties.iter().map(|property| {
        let (field, name) = (as_field(property), &property.name);
        let Property { ident, vis, docs, .. } = property;
        quote! {
            #(#docs)*
            #vis fn #ident(&self) -> #nmdb::Result<#field::Read<'a>> {
                #field::read(&self.object, #name)
            }
        }
    });
    let getters_for_changes = properties.iter().map(|property| {
        let (field, name) = (as_field(property), &property.name);
        let Property { ident, vis, docs, .. } = property;
        quote! {
            #(#docs)*
            #vis fn #ident(&self) -> #nmdb::Result<#field::Read<'_>> {
                #field::read(self.object.view(), #name)
            }
        }
    });
    let setters = others().map(|property| {
        let (field, name) = (as_field(property), &property.name);
        let Property { ident, vis, .. } = property;
        let set = format_ident!("set_{}", ident.to_string().trim_start_matches("r#"));
        let doc = format!("Sets `{ident}`.");
        let open = property.collection().map(|(collection, element, open)| {
            let change = format_ident!("{}_mut", ident.to_string().trim_start_matches("r#"));
            let doc = format!("`{ident}`, for changes.");
            quote! {
                #[doc = #doc]
                #vis fn #change(&mut self) -> #nmdb::Result<#nmdb::#collection<'_, #element>> {
                    self.object.#open(#name).map(#nmdb::#collection::new)
                }
            }
        });
        quote! {
            #[doc = #doc]
            #vis fn #set(&mut self, value: #field::Write<'_>) -> #nmdb::Result<&mut Self> {
                #field::write(&mut self.object, #name, value)?;
                Ok(self)
            }
            #open
        }
    });
    let kind = if is_embedded {
        quote!(impl #nmdb::Embedded for #ident {})
    } else {
        let create = match key {
            Some(key) => {
                let ty = key.ty;
                quote! {
                    let key = #nmdb::Element::as_write(#nmdb::Keyed::primary(self));
                    transaction.create_with_key(<Self as #nmdb::Model>::CLASS, <#ty as #nmdb::Scalar>::value(key))
                }
            }
            None => quote!(transaction.create(<Self as #nmdb::Model>::CLASS)),
        };
        let keyed = key.map(|Property { ident: field, ty, .. }| {
            quote! {
                impl #nmdb::Keyed for #ident {
                    type Primary = #ty;

                    fn primary(&self) -> &#ty {
                        &self.#field
                    }
                }
            }
        });
        quote! {
            impl #nmdb::Entity for #ident {
                fn create<'t>(&self, transaction: #nmdb::DynamicMut<'t>) -> #nmdb::Result<#nmdb::ObjectMut<'t>> {
                    #create
                }
            }
            #keyed
        }
    };
    let find_key = (!is_embedded).then(|| {
        quote! {
            /// What finds the object again, also after a transaction.
            pub fn key(&self) -> #nmdb::Key<#ident> {
                #nmdb::Key::of(&self.object)
            }
        }
    });
    let find_key_for_changes = (!is_embedded).then(|| {
        quote! {
            /// What finds the object again, also after a transaction.
            pub fn key(&self) -> #nmdb::Key<#ident> {
                #nmdb::Key::of(self.object.view())
            }
        }
    });
    let class_text = LitStr::new(&class, ident.span());
    let read_doc = format!("A [`{ident}`] in the database, for reading.");
    let change_doc = format!("A [`{ident}`] in the database, for changes.");
    let columns_doc = format!("The fields of a [`{ident}`] for conditions and orders.");
    // The fields of the struct can be private, and then so are the functions for them.
    Ok(quote! {
        #[doc = #read_doc]
        #[derive(Clone)]
        #vis struct #read<'a> {
            object: #nmdb::Object<'a>,
        }

        #[doc = #change_doc]
        #vis struct #change<'a> {
            object: #nmdb::ObjectMut<'a>,
        }

        #[doc = #columns_doc]
        #[allow(dead_code)]
        #vis struct #columns {
            #(#field_columns,)*
        }

        #[automatically_derived]
        #[allow(dead_code)]
        impl<'a> #read<'a> {
            #find_key

            /// Copies the object out of the database.
            pub fn load(&self) -> #nmdb::Result<#ident> {
                <#ident as #nmdb::Model>::load(::core::clone::Clone::clone(self))
            }

            /// The object, for functions that take names.
            pub fn dynamic(&self) -> &#nmdb::Object<'a> {
                &self.object
            }

            #(#getters)*
        }

        #[automatically_derived]
        #[allow(dead_code)]
        impl<'a> #change<'a> {
            #find_key_for_changes

            /// The object, for functions that take names.
            pub fn dynamic_mut(&mut self) -> &mut #nmdb::ObjectMut<'a> {
                &mut self.object
            }

            #(#getters_for_changes)*
            #(#setters)*
        }

        #[automatically_derived]
        impl<'a> ::core::convert::From<#nmdb::Object<'a>> for #read<'a> {
            fn from(object: #nmdb::Object<'a>) -> Self {
                #read { object }
            }
        }

        #[automatically_derived]
        impl<'a> ::core::convert::From<#nmdb::ObjectMut<'a>> for #change<'a> {
            fn from(object: #nmdb::ObjectMut<'a>) -> Self {
                #change { object }
            }
        }

        #[automatically_derived]
        impl #nmdb::Model for #ident {
            const CLASS: &'static str = #class_text;
            type Ref<'a> = #read<'a>;
            type Mut<'a> = #change<'a>;
            type Fields = #columns;

            fn class(models: &mut #nmdb::Models) -> #nmdb::Class {
                #nmdb::Class::new(#class_text)#embedded #class_key #(#class_properties)*
            }

            fn fields(prefix: &str) -> Self::Fields {
                #columns { #(#new_columns,)* }
            }

            fn load(object: Self::Ref<'_>) -> #nmdb::Result<Self> {
                Ok(#ident { #(#loads,)* })
            }

            #[allow(unused_variables)]
            fn store(&self, object: &mut #nmdb::ObjectMut<'_>) -> #nmdb::Result<()> {
                #(#stores)*
                Ok(())
            }
        }

        #kind
    })
}
