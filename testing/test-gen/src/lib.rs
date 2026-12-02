//! `#[kernel_test]`

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{ItemFn, LitInt, meta::ParseNestedMeta, parse_macro_input};

/// Registers a `fn()` as an in-kernel test.
///
/// Options: `timeout_ms = N`, `cpus = N`, `clean_before`, `clean_after`, `clean` (clean before and after), `should_panic`, `ignore`.
#[proc_macro_attribute]
pub fn kernel_test(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut config = quote!(::test_types::TestConfig::new());
    let parser = syn::meta::parser(|meta| {
        config.extend(option(&meta)?);
        Ok(())
    });
    parse_macro_input!(args with parser);
    let function = parse_macro_input!(input as ItemFn);

    // A signature other than `fn()` fails to coerce to the descriptor's `entry`.
    let name = &function.sig.ident;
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

/// The `TestConfig` builder calls for one option. A zero count fails const evaluation.
fn option(meta: &ParseNestedMeta<'_>) -> syn::Result<TokenStream2> {
    let flags = |flags: &[&str]| {
        let flags = flags.iter().map(|flag| format_ident!("{flag}"));
        quote!(#(.with_flags(::test_types::Flags::#flags))*)
    };
    let name = meta.path.get_ident().map(ToString::to_string);
    Ok(match name.as_deref() {
        Some("timeout_ms") => {
            let ms: LitInt = meta.value()?.parse()?;
            quote!(.with_timeout_ms(::core::num::NonZeroU32::new(#ms).unwrap()))
        }
        Some("cpus") => {
            let cpus: LitInt = meta.value()?.parse()?;
            quote!(.with_cpus(::core::num::NonZeroU16::new(#cpus).unwrap()))
        }
        Some("clean") => flags(&["CLEAN_BEFORE", "CLEAN_AFTER"]),
        Some("clean_before") => flags(&["CLEAN_BEFORE"]),
        Some("clean_after") => flags(&["CLEAN_AFTER"]),
        Some("should_panic") => flags(&["SHOULD_PANIC"]),
        Some("ignore") => flags(&["IGNORE"]),
        _ => {
            return Err(meta.error(
                "expected `timeout_ms = N`, `cpus = N`, `clean`, `clean_before`, `clean_after`, \
                 `should_panic` or `ignore`",
            ));
        }
    })
}
