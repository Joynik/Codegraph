// The catalog macro resolves these crates at its invocation site.
#[cfg(feature = "css-lsp")]
use ::codegraph_css_lsp;
#[cfg(feature = "dart-lsp")]
use ::codegraph_dart_lsp;
#[cfg(feature = "html-lsp")]
use ::codegraph_html_lsp;

use codegraph_server_policy::Policy;
macro_rules! policies {
    ($(($feature:literal, $module:ident, $server_feature:literal, $server:ident $(, $analysis:ident)?)),+) => {
        pub fn compiled(lang: &str) -> bool {
            match lang {
                $($feature => cfg!(feature = $server_feature),)+
                _ => false,
            }
        }
        pub fn versions(lang: &str) -> [&'static str; 5] {
            let adapter = match lang {
                $(#[cfg(feature = $server_feature)] $feature => $server::VERSION,)+
                _ => "",
            };
            [
                adapter, codegraph_lsp::VERSION, codegraph_server_policy::VERSION,
                codegraph_semantic_layer::VERSION, env!("CARGO_PKG_VERSION"),
            ]
        }
        pub fn policy(lang: &str) -> Policy {
            match lang {
                $(#[cfg(feature = $server_feature)] $feature => $server::policy(),)+
                _ => Policy::default(),
            }
        }
    };
}
codegraph_languages::catalog!(policies);
pub fn occurrence_kinds(lang: &str, files: usize) -> Option<&'static [&'static str]> {
    let (min, kinds) = policy(lang).occurrences?;
    (files >= min).then_some(kinds)
}
