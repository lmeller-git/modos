//! `#[kernel_test]`

use proc_macro::TokenStream;
use quote::quote;
use syn::{ItemFn, LitInt, ReturnType, meta::ParseNestedMeta, parse_macro_input, spanned::Spanned};

#[derive(Default)]
struct Args {
    timeout_ms: Option<u32>,
    cpus: Option<u16>,
    clean_before: bool,
    clean_after: bool,
    should_panic: bool,
    ignore: bool,
}

impl Args {
    fn parse(&mut self, meta: &ParseNestedMeta<'_>) -> syn::Result<()> {
        let path = &meta.path;
        if path.is_ident("timeout_ms") {
            self.timeout_ms = Some(nonzero(meta)?);
        } else if path.is_ident("cpus") {
            self.cpus = Some(nonzero(meta)?);
        } else if path.is_ident("clean") {
            self.clean_before = true;
            self.clean_after = true;
        } else if path.is_ident("clean_before") {
            self.clean_before = true;
        } else if path.is_ident("clean_after") {
            self.clean_after = true;
        } else if path.is_ident("should_panic") {
            self.should_panic = true;
        } else if path.is_ident("ignore") {
            self.ignore = true;
        } else {
            return Err(meta.error(
                "expected `timeout_ms = N`, `cpus = N`, `clean`, `clean_before`, `clean_after`, \
                 `should_panic` or `ignore`",
            ));
        }
        Ok(())
    }

    fn config(&self) -> proc_macro2::TokenStream {
        let mut config = quote!(::test_types::TestConfig::new());
        if let Some(ms) = self.timeout_ms {
            config = quote!(#config.with_timeout_ms(::core::num::NonZeroU32::new(#ms).unwrap()));
        }
        if let Some(cpus) = self.cpus {
            config = quote!(#config.with_cpus(::core::num::NonZeroU16::new(#cpus).unwrap()));
        }
        let flags: Vec<_> = [
            (self.clean_before, quote!(CLEAN_BEFORE)),
            (self.clean_after, quote!(CLEAN_AFTER)),
            (self.should_panic, quote!(SHOULD_PANIC)),
            (self.ignore, quote!(IGNORE)),
        ]
        .into_iter()
        .filter_map(|(set, flag)| set.then_some(flag))
        .collect();
        if !flags.is_empty() {
            config = quote!(#config.with_flags(
                ::test_types::Flags::empty()#(.union(::test_types::Flags::#flags))*
            ));
        }
        config
    }
}

fn nonzero<N>(meta: &ParseNestedMeta<'_>) -> syn::Result<N>
where
    N: core::str::FromStr + Default + PartialEq,
    N::Err: core::fmt::Display,
{
    let lit: LitInt = meta.value()?.parse()?;
    let value = lit.base10_parse::<N>()?;
    if value == N::default() {
        return Err(syn::Error::new(lit.span(), "must not be zero"));
    }
    Ok(value)
}

/// Registers a `fn()` as an in-kernel test.
///
/// Options: `timeout_ms = N`, `cpus = N`, `clean_before`, `clean_after`, `clean` (clean before and after), `should_panic`, `ignore`.
#[proc_macro_attribute]
pub fn kernel_test(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut parsed = Args::default();
    let parser = syn::meta::parser(|meta| parsed.parse(&meta));
    parse_macro_input!(args with parser);
    let function = parse_macro_input!(input as ItemFn);

    if let Err(err) = check_signature(&function) {
        return err.into_compile_error().into();
    }

    let name = &function.sig.ident;
    let config = parsed.config();
    quote! {
        #[cfg(kernel_test)]
        #function

        #[cfg(kernel_test)]
        const _: () = {
            #[used]
            #[unsafe(link_section = ".kernel_tests.entries")]
            static DESCRIPTOR: ::test_types::TestDescriptor = ::test_types::TestDescriptor::new(
                ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name)),
                #config,
                #name,
            );
        };
    }
    .into()
}

fn check_signature(function: &ItemFn) -> syn::Result<()> {
    let sig = &function.sig;
    let unsupported = [
        (sig.constness.is_some(), "const"),
        (sig.asyncness.is_some(), "async"),
        (sig.abi.is_some(), "extern"),
        (!sig.generics.params.is_empty(), "generic"),
        (!sig.inputs.is_empty(), "parameterised"),
    ];
    if let Some((_, what)) = unsupported.iter().find(|(bad, _)| *bad) {
        return Err(syn::Error::new(
            sig.span(),
            format!("kernel tests cannot be {what}"),
        ));
    }
    if !matches!(sig.output, ReturnType::Default) {
        return Err(syn::Error::new(
            sig.output.span(),
            "kernel tests return `()`; fail by panicking",
        ));
    }
    Ok(())
}
