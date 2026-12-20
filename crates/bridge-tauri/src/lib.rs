//! Rules share the file parser. Only positioned evidence survives publication.
pub mod tauri;
use codegraph_languages::language;
use codegraph_syntax as syntax;

pub use codegraph_ipc::Rule;
pub use codegraph_ipc::{Edge, Fact, Kind, Link, Site};
#[cfg(test)]
use std::path::Path;
pub use tauri::RULE;
#[test]
fn independently_registered_rule_receives_the_parsed_tree() {
    let rules = [
        tauri::RULE,
        Rule {
            id: 2,
            version: 1,
            languages: &["rust"],
            extensions: &["rs"],
            extract: |path, text, node, out| {
                out.push(Fact {
                    file_site: Site::at(path, text, node),
                    mechanism: 2,
                    name: "demo".into(),
                    kind: Kind::Command,
                })
            },
            link: |facts, _| {
                facts
                    .iter()
                    .map(|f| Edge {
                        frontend: f.file_site.clone(),
                        backend: f.file_site.clone(),
                        registration: f.file_site.clone(),
                        caller: "demo".into(),
                        command: f.name.clone(),
                    })
                    .collect()
            },
        },
    ];
    let path = Path::new("demo.rs");
    let text = "fn demo() {}";
    let tree = codegraph_parser::parse(path, text).unwrap().unwrap();
    let mut facts = vec![];
    codegraph_ipc::collect("rust", &rules, path, text, tree.root_node(), &mut facts);
    let links = codegraph_ipc::resolve(&rules, &facts, &std::collections::BTreeSet::new());
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].mechanism, 2);
}

pub fn backend(lang: &str) -> bool {
    lang == "rust"
}
pub fn requires_index(base: &std::path::Path, lang: &str) -> bool {
    backend(lang) && base.join("src-tauri").is_dir()
}
