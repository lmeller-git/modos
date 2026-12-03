//! `#[kernel_test]`

use proc_macro::TokenStream;
use proc_macro2::TokenStream as TokenStream2;
use quote::{format_ident, quote};
use syn::{
    ItemFn,
    LitInt,
    LitStr,
    Token,
    meta::ParseNestedMeta,
    parse_macro_input,
    punctuated::Punctuated,
};

/// Joins the extra QEMU arguments; mirrors `ktest::QEMU_ARG_SEPARATOR`.
const QEMU_ARG_SEPARATOR: char = '\0';

/// Registers a `fn()` as an in-kernel test.
///
/// Options: `timeout_ms = N`, `cpus = N`, `qemu_args = ["-m", "256M", ..]` (appended to the
/// harness's QEMU arguments), `clean_before`, `clean_after`, `clean` (clean before and after),
/// `should_panic`, `ignore`.
#[proc_macro_attribute]
pub fn kernel_test(args: TokenStream, input: TokenStream) -> TokenStream {
    let mut config = quote!(::ktest::TestConfig::new());
    let mut qemu_args = String::new();
    let parser = syn::meta::parser(|meta| {
        if meta.path.is_ident("qemu_args") {
            qemu_args = parse_qemu_args(&meta)?;
        } else {
            config.extend(option(&meta)?);
        }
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
            static DESCRIPTOR: ::ktest::TestDescriptor = ::ktest::TestDescriptor::new(
                ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name)),
                #qemu_args,
                #config,
                #name,
            );
        };
    }
    .into()
}

/// `qemu_args = ["..", ..]`, encoded for `ktest::qemu_args`.
fn parse_qemu_args(meta: &ParseNestedMeta<'_>) -> syn::Result<String> {
    let input = meta.value()?;
    let content;
    syn::bracketed!(content in input);
    let args = Punctuated::<LitStr, Token![,]>::parse_terminated(&content)?;
    let mut encoded = Vec::with_capacity(args.len());
    for arg in &args {
        let value = arg.value();
        if value.is_empty() || value.contains(QEMU_ARG_SEPARATOR) {
            return Err(syn::Error::new(
                arg.span(),
                "a QEMU argument must be non-empty and free of NUL",
            ));
        }
        encoded.push(value);
    }
    Ok(encoded.join(&String::from(QEMU_ARG_SEPARATOR)))
}

/// The `TestConfig` builder calls for one option. A zero count fails const evaluation.
fn option(meta: &ParseNestedMeta<'_>) -> syn::Result<TokenStream2> {
    let flags = |flags: &[&str]| {
        let flags = flags.iter().map(|flag| format_ident!("{flag}"));
        quote!(#(.with_flags(::ktest::Flags::#flags))*)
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
                "expected `timeout_ms = N`, `cpus = N`, `qemu_args = [..]`, `clean`, \
                 `clean_before`, `clean_after`, `should_panic` or `ignore`",
            ));
        }
    })
}
