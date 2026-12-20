//! Assemble IPC rules separately from graph passes that need resolved calls.
use codegraph_ipc::Rule;
pub use codegraph_ipc::{Edge, Fact, Kind, Link, Site};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
const RULES: &[Rule] = &[
    #[cfg(all(feature = "rust", feature = "typescript"))]
    codegraph_bridge_tauri::RULE,
];
pub fn versions() -> Vec<(u16, u16)> {
    RULES.iter().map(|rule| (rule.id, rule.version)).collect()
}
pub(crate) fn inputs() -> impl Iterator<Item = &'static [&'static str]> {
    RULES
        .iter()
        .map(|r| r.languages)
        .chain([codegraph_bridge_ffi::INPUTS])
}
pub fn extract(path: &Path, text: &str, root: tree_sitter::Node, out: &mut Vec<Fact>) {
    if let Some(lang) = crate::language(path) {
        codegraph_ipc::collect(lang, RULES, path, text, root, out)
    }
}
pub fn link(facts: &[Fact], apps: &BTreeSet<PathBuf>) -> Vec<Link> {
    codegraph_ipc::resolve(RULES, facts, apps)
}
#[test]
fn unique_rule_ids() {
    assert_eq!(
        versions()
            .iter()
            .map(|pair| pair.0)
            .collect::<BTreeSet<_>>()
            .len(),
        RULES.len()
    );
}
