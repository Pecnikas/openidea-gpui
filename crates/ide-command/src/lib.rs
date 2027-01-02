//! Declares OpenIDEA's backend commands once, on the fn that implements them.
//!
//! A command is an `ide-host` fn with `#[command]`; its module lists it in `domain!`, and `ide-host` lists its
//! domains in `domains!`. From that come the JSON-RPC handler `openidea-server` answers and, for a command that
//! takes the host, the branch a remote window sends to that server. Every command declares its trust class.
//!
//! The examples below build against a stand-in for `ide-host` (`src/doctest_host.rs`). Every
//! `compile_fail` example differs from the example before it only by the mistake it names.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::todo, clippy::dbg_macro))]

use heck::ToLowerCamelCase;
use proc_macro::TokenStream;
use proc_macro2::TokenStream as T2;
use quote::{ToTokens, format_ident, quote};
use syn::ext::IdentExt;
use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::{FnArg, GenericArgument, Ident, ItemFn, Pat, PathArguments, ReturnType, Token, Type};

/// `#[command(trust = …)]` on a project-host command's implementation in `ide-host`.
///
/// The fn's name is the command's name. Parameters of type `&Host` or `&Arc<Host>`, `window: &str` and `plugins: &Arc<PluginHost>` are injected;
/// every other parameter is an argument, owned, whose key is its camelCase name, and
/// `Channel<T>` streams values back.
/// A result of type `IdeResult<T>` is returned as is; any other result is a success. A JSON-RPC
/// request that leaves out an argument marked `#[default]` gets the type's default, so servers
/// keep answering clients older than the argument.
///
/// Options:
/// - `trust = always | outside_restricted | trusted` (required): where the command may run;
///   `always` includes Restricted Mode, `outside_restricted` needs no project or a trusted
///   one, `trusted` needs a trusted project.
/// - `remote = local | queued`: on the host of a remote window (`Host::remote_link`) a command that
///   takes the host is sent to the project's server and its reply returned (`Default` when an
///   infallible one gets none). `local` keeps it on this machine; `queued` sends it in order
///   without waiting, for keystrokes and the like.
///
/// A command that does not take the host runs on this machine in a remote window, too: it can't know of the server.
/// `ide-host` lists those with the reason for each in `tests/command_runs_here.txt`.
///
/// ```
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     use crate::{Host, IdeResult, ops::Channel};
///     use ide_command::command;
///
///     /// Renames a branch.
///     #[command(trust = trusted)]
///     pub async fn vcs_rename_branch(
///         host: &Host,
///         window: &str,
///         from: String,
///         to: String,
///         unset_upstream: bool,
///     ) -> IdeResult<()> {
///         Ok(())
///     }
///
///     #[command(trust = always)]
///     pub fn vcs_watch(window: &str, #[default] depth: u32, on_event: Channel<u32>) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_rename_branch, vcs_watch);
/// }
///
/// ide_command::domains!(vcs: crate::vcs);
///
/// fn main() {
///     use catalogue::TrustClass;
///     let mut d = rpc::Dispatcher::default();
///     register_domains(&mut d);
///     assert_eq!(d.0, [("vcs_rename_branch", TrustClass::Trusted), ("vcs_watch", TrustClass::Always)]);
/// }
/// ```
///
/// A command without a trust class:
///
/// ```compile_fail
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
/// # fn main() {}
/// ```
///
/// A command its module doesn't list:
///
/// ```compile_fail,E0425
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     #[ide_command::command(trust = always)]
///     pub fn vcs_unwatch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
/// # fn main() {}
/// ```
///
/// Two commands with one name, in different modules:
///
/// ```compile_fail,E0428
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
///
/// pub mod search {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(search: vcs_watch);
/// }
/// # fn main() {}
/// ```
///
/// A borrowed argument:
///
/// ```compile_fail
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str, path: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
/// # fn main() {}
/// ```
///
/// A stream that isn't a `Channel<T>`:
///
/// ```compile_fail
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     use crate::ops::Emit;
///
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str, on_event: Emit<u32>) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
/// # fn main() {}
/// ```
#[proc_macro_attribute]
pub fn command(attr: TokenStream, item: TokenStream) -> TokenStream {
    let opts = syn::parse_macro_input!(attr as Opts);
    let f = syn::parse_macro_input!(item as ItemFn);
    expand_command(opts, f).unwrap_or_else(|e| e.to_compile_error()).into()
}

fn expand_command(opts: Opts, mut f: ItemFn) -> syn::Result<T2> {
    opts.only(&["trust", "remote"])?;
    let trust = opts.trust()?;
    let forward = match opts.value("remote") {
        None => Forward::Reply,
        Some(Some(m)) if m == "local" => Forward::Local,
        Some(Some(m)) if m == "queued" => Forward::Queued,
        Some(v) => return Err(error(v.as_ref().unwrap_or(&f.sig.ident), "`remote = local | queued`")),
    };
    // `#[default]` is read here and not emitted.
    let defaulted: Vec<bool> = f
        .sig
        .inputs
        .iter_mut()
        .map(|input| match input {
            FnArg::Typed(pt) => {
                let before = pt.attrs.len();
                pt.attrs.retain(|a| !a.path().is_ident("default"));
                pt.attrs.len() != before
            }
            FnArg::Receiver(_) => false,
        })
        .collect();
    let name = &f.sig.ident;
    if !f.sig.generics.params.is_empty() {
        return Err(syn::Error::new_spanned(&f.sig.generics, "a command is not generic"));
    }
    let is_async = f.sig.asyncness.is_some();
    let mut rpc_call = Vec::new(); // every parameter in declared order, for the JSON-RPC handler
    let mut remote_args = Vec::new(); // the arguments, for a remote window's call
    let mut host = None;
    let mut needs_plugins = false;
    for (input, defaulted) in f.sig.inputs.iter().zip(defaulted) {
        let FnArg::Typed(pt) = input else {
            return Err(error(input, "a command is a free fn"));
        };
        let Pat::Ident(pi) = &*pt.pat else {
            return Err(error(&pt.pat, "command parameters are plain identifiers"));
        };
        let ident = &pi.ident;
        let plain_only = || error(ident, "`#[default]` marks a plain argument");
        if defaulted && injected(ident, &pt.ty).is_some() {
            return Err(plain_only());
        }
        match injected(ident, &pt.ty) {
            Some(Injected::Host) => {
                host = Some(ident.clone());
                rpc_call.push(quote!(&c.host));
                continue;
            }
            Some(Injected::Window) => {
                rpc_call.push(quote!(&c.window));
                continue;
            }
            Some(Injected::Plugins) => {
                needs_plugins = true;
                rpc_call.push(quote!(&plugins));
                continue;
            }
            None => {}
        }
        if matches!(&*pt.ty, Type::Reference(_)) {
            return Err(error(
                &pt.ty,
                "command arguments are owned; the injected references are `&Host`, `window: &str` and `plugins: &Arc<PluginHost>`",
            ));
        }
        let seg = last_segment(&pt.ty);
        if seg.is_some_and(|s| s.ident == "Emit") {
            return Err(error(&pt.ty, "a command streams through `Channel<T>`, not `Emit<T>`"));
        }
        let key = ident.unraw().to_string().to_lower_camel_case();
        if seg.is_some_and(|s| s.ident == "Channel" && type_argument(s).is_some()) {
            if defaulted {
                return Err(plain_only());
            }
            rpc_call.push(quote!(c.sender(#key)?));
            remote_args.push(quote!(__call.channel(#key, #ident);));
        } else {
            let ty = &pt.ty;
            // A path the UI joined on Windows has `\`, which is part of a name on the server's Linux.
            remote_args.push(if is_path_argument(&pt.ty) {
                quote!(__call.path(#key, &#ident);)
            } else {
                quote!(__call.arg(#key, &#ident);)
            });
            rpc_call.push(if defaulted {
                quote!(c.arg::<::core::option::Option<#ty>>(#key)?.unwrap_or_default())
            } else {
                quote!(c.arg(#key)?)
            });
        }
    }

    let ret: Type = match &f.sig.output {
        ReturnType::Default => syn::parse_quote!(()),
        ReturnType::Type(_, t) => (**t).clone(),
    };
    let fallible = last_segment(&ret).is_some_and(|s| s.ident == "IdeResult");
    let await_ = is_async.then(|| quote!(.await));
    let invoke = quote!(super::#name(#(#rpc_call),*) #await_);
    let invoke = if fallible { invoke } else { quote!(Ok(#invoke)) };
    let plugins = needs_plugins.then(|| {
        quote! {
            let plugins = c.host.plugin_host()
                .ok_or_else(|| crate::IdeError::unavailable("the plugin host has shut down"))?;
        }
    });
    let module = format_ident!("__cmd_{}", name);
    let unique = format_ident!("__command_{}", name);
    let name_str = name.unraw().to_string();
    // The remote window's branch, at the top of the implementation.
    let sent = match forward {
        Forward::Local => None,
        Forward::Queued if is_async => return Err(error(name, "`remote = queued` is for a command that isn't async")),
        Forward::Queued if fallible => Some(quote!(__call.queue())),
        Forward::Queued => Some(quote!({
            __call.queue().ok();
        })),
        Forward::Reply => {
            let reply = if is_async { quote!(__call.send().await) } else { quote!(__call.wait()) };
            Some(if fallible { reply } else { quote!(#reply.unwrap_or_default()) })
        }
    };
    let takes_host = host.is_some();
    let remote = host.zip(sent).map(|(host, sent)| {
        quote! {
            if let ::core::option::Option::Some(__link) = #host.remote_link() {
                #[allow(unused_mut)]
                let mut __call = __link.call(#name_str);
                #(#remote_args)*
                return #sent;
            }
        }
    });
    let (attrs, vis, sig, stmts) = (&f.attrs, &f.vis, &f.sig, &f.block.stmts);

    Ok(quote! {
        #(#attrs)* #vis #sig {
            #remote
            #(#stmts)*
        }

        // Resolves only if this module's `domain!` lists the command.
        const _: () = self::__listed::#name;

        // An exported macro lives at the root of the crate, so two commands with one name clash wherever they are;
        // else the later one would take the place of the earlier, with its trust class.
        #[doc(hidden)]
        #[macro_export]
        macro_rules! #unique {
            () => {};
        }

        #[doc(hidden)]
        #[allow(non_snake_case)]
        pub mod #module {
            #[allow(unused_imports)]
            use super::*;
            pub const TRUST: crate::catalogue::TrustClass = crate::catalogue::TrustClass::#trust;
            pub const TAKES_HOST: bool = #takes_host;
            /// The JSON-RPC handler.
            pub async fn rpc(c: crate::rpc::Call) -> crate::IdeResult<impl ::serde::Serialize + use<>> {
                #plugins
                #invoke
            }
        }
    })
}

/// `domain!(vcs: vcs_status, vcs_rename_branch, …)`: the commands one `ide-host` module
/// declares with `#[command]`, in any order. It goes once at the end of that module and gives it
/// the server's `register`; `domains!` names the domain.
///
/// ```
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
/// # fn main() {}
/// ```
///
/// A listed name that isn't a command:
///
/// ```compile_fail,E0433
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch, vcs_unwatch);
/// }
/// # fn main() {}
/// ```
#[proc_macro]
pub fn domain(input: TokenStream) -> TokenStream {
    let Domain { name, commands } = syn::parse_macro_input!(input as Domain);
    let modules: Vec<_> = commands.iter().map(|c| format_ident!("__cmd_{}", c)).collect();
    let list = format_ident!("__domain_{}", name);
    let names = commands.iter().map(|c| c.unraw().to_string());
    let listed = commands.iter();
    quote! {
        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        mod __listed {
            #( pub(super) const #listed: () = (); )*
        }

        // Resolves only from the `domains!` entry that names this domain.
        #[doc(hidden)]
        #[allow(non_upper_case_globals)]
        pub(crate) const #list: () = ();

        /// Adds this module's commands to the server.
        pub(crate) fn register(d: &mut crate::rpc::Dispatcher) {
            #(
                d.add(#names, #modules::TRUST, #modules::rpc);
                if !#modules::TAKES_HOST {
                    d.runs_here(#names);
                }
            )*
        }
    }
    .into()
}

/// `domains!(vcs: crate::ops::vcs::commands, …)`, once in `ide-host`: every domain, by the name
/// its `domain!` gives it and the crate path of its module. It gives the server
/// `register_domains`.
///
/// ```
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
///
/// ide_command::domains!(vcs: crate::vcs);
/// # fn main() {}
/// ```
///
/// A domain under another name than its `domain!` gives it:
///
/// ```compile_fail,E0425
/// # include!("doctest_host.rs");
/// pub mod vcs {
///     #[ide_command::command(trust = always)]
///     pub fn vcs_watch(window: &str) -> bool {
///         true
///     }
///
///     ide_command::domain!(vcs: vcs_watch);
/// }
///
/// ide_command::domains!(git: crate::vcs);
/// # fn main() {}
/// ```
#[proc_macro]
pub fn domains(input: TokenStream) -> TokenStream {
    let entries = syn::parse_macro_input!(input with Punctuated::<DomainPath, Token![,]>::parse_terminated);
    let mut names = Vec::new();
    let mut paths = Vec::new();
    for DomainPath { name, path } in entries {
        if path.leading_colon.is_some() || path.segments.first().is_none_or(|s| s.ident != "crate") {
            return error(&path, "a domain's path starts with `crate::`").to_compile_error().into();
        }
        names.push(name);
        paths.push(path);
    }
    let lists: Vec<_> = names.iter().map(|n| format_ident!("__domain_{}", n)).collect();
    quote! {
        #( const _: () = #paths::#lists; )*

        /// Adds every domain's commands to the server.
        pub(crate) fn register_domains(d: &mut crate::rpc::Dispatcher) {
            #( #paths::register(d); )*
        }
    }
    .into()
}

/// What a call on a remote window's host does.
enum Forward {
    /// Runs on the server; the caller gets its reply.
    Reply,
    /// Runs on the server after the queued calls before it; the caller doesn't wait.
    Queued,
    /// Runs on this machine.
    Local,
}

enum Injected {
    Host,
    Window,
    Plugins,
}

/// `&Host` or `&Arc<Host>` under any name, `window: &str`, `plugins: &Arc<PluginHost>`.
fn injected(ident: &Ident, ty: &Type) -> Option<Injected> {
    let Type::Reference(r) = ty else { return None };
    if r.mutability.is_some() {
        return None;
    }
    let seg = last_segment(&r.elem)?;
    let arc_of =
        |name: &str| seg.ident == "Arc" && type_argument(seg).and_then(last_segment).is_some_and(|s| s.ident == name);
    if seg.ident == "Host" || arc_of("Host") {
        Some(Injected::Host)
    } else if ident == "window" && seg.ident == "str" {
        Some(Injected::Window)
    } else if ident == "plugins" && arc_of("PluginHost") {
        Some(Injected::Plugins)
    } else {
        None
    }
}

fn last_segment(ty: &Type) -> Option<&syn::PathSegment> {
    match ty {
        Type::Path(p) if p.qself.is_none() => p.path.segments.last(),
        _ => None,
    }
}

/// `PathBuf`, `Option<PathBuf>` or `Vec<PathBuf>`: the arguments `remote_link::Call::path` knows how to spell.
fn is_path_argument(ty: &Type) -> bool {
    let is_path = |ty: &Type| last_segment(ty).is_some_and(|s| s.ident == "PathBuf");
    is_path(ty)
        || last_segment(ty)
            .filter(|s| s.ident == "Option" || s.ident == "Vec")
            .and_then(type_argument)
            .is_some_and(is_path)
}

fn type_argument(seg: &syn::PathSegment) -> Option<&Type> {
    match &seg.arguments {
        PathArguments::AngleBracketed(a) => a.args.iter().find_map(|g| match g {
            GenericArgument::Type(t) => Some(t),
            _ => None,
        }),
        _ => None,
    }
}

fn error(span: impl ToTokens, message: &str) -> syn::Error {
    syn::Error::new_spanned(span, message)
}

/// `name: a, b, …`
struct Domain {
    name: Ident,
    commands: Punctuated<Ident, Token![,]>,
}

impl Parse for Domain {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![:]>()?;
        Ok(Self { name, commands: Punctuated::parse_terminated(input)? })
    }
}

/// `name: crate::path`
struct DomainPath {
    name: Ident,
    path: syn::Path,
}

impl Parse for DomainPath {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let name = input.parse()?;
        input.parse::<Token![:]>()?;
        Ok(Self { name, path: input.parse()? })
    }
}

/// An attribute's options: `key = value` and bare `key`.
struct Opts(Vec<(Ident, Option<Ident>)>);

impl Parse for Opts {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut out = Vec::new();
        while !input.is_empty() {
            let key: Ident = input.parse()?;
            let value = if input.peek(Token![=]) {
                input.parse::<Token![=]>()?;
                // `async` is a keyword.
                Some(Ident::parse_any(input)?)
            } else {
                None
            };
            out.push((key, value));
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(Self(out))
    }
}

impl Opts {
    fn value(&self, key: &str) -> Option<Option<Ident>> {
        self.0.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
    }

    fn only(&self, known: &[&str]) -> syn::Result<()> {
        match self.0.iter().map(|(k, _)| k).find(|k| !known.iter().any(|n| *k == n)) {
            Some(k) => Err(error(k, &format!("unknown option; the options are {}", known.join(", ")))),
            None => Ok(()),
        }
    }

    fn trust(&self) -> syn::Result<T2> {
        match self.value("trust").flatten().map(|t| t.to_string()).as_deref() {
            Some("always") => Ok(quote!(Always)),
            Some("outside_restricted") => Ok(quote!(OutsideRestricted)),
            Some("trusted") => Ok(quote!(Trusted)),
            _ => Err(syn::Error::new(
                proc_macro2::Span::call_site(),
                "every command declares its trust class: `trust = always | outside_restricted | trusted`",
            )),
        }
    }
}
