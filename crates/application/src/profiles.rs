use codegraph_server_policy::Policy;
macro_rules! policies {
    ($(($feature:literal, $module:ident, $server:ident $(, $analysis:ident)?)),+) => {
        pub fn versions(lang: &str) -> [&'static str; 5] {
            let adapter = match lang {
                $(#[cfg(feature = $feature)] $feature => $server::VERSION,)+
                _ => "",
            };
            [
                adapter, codegraph_lsp::VERSION, codegraph_server_policy::VERSION,
                codegraph_semantic_layer::VERSION, env!("CARGO_PKG_VERSION"),
            ]
        }
        pub fn policy(lang: &str) -> Policy {
            match lang {
                $(#[cfg(feature = $feature)] $feature => $server::policy(),)+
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
pub fn generic(lang: &str) -> bool {
    codegraph_languages::KNOWN.contains(&lang)
        && !matches!(lang, "swift" | "rust" | "python" | "typescript")
}
