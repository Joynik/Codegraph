use codegraph_server_policy::Policy;
macro_rules! policies {
    ($(($feature:literal, $module:ident, $server:ident $(, $analysis:ident)?)),+) => {
        pub fn policy(lang:&str)->Policy{
            match lang {
                $ (#[cfg(feature=$feature)] $feature => $server::policy(),)+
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
