pub use tree_sitter_swift::LANGUAGE;
pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
        incremental_function: Some("function_declaration"),
        incremental_nodes: &[
            "parameters",
            "block",
            "return_statement",
            "expression_statement",
            "call_expression",
            "arguments",
            "integer_literal",
            "boolean_literal",
        ],
        definitions: &["function_declaration"],
        calls: &["call_expression"],
        guards: &["if_statement"],
        retry: Some(retry),
        ..Default::default()
    }
}
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "swift",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["swift"],
    query: || codegraph_api::QueryRules {
        ..Default::default()
    },
    idle_seconds: 300,
    native: false,
    adapter: None,
    legacy_receiver: |_| false,
    test_path: |s| s.ends_with("Tests.swift"),
    app_dirs: &[],
    compiler: Some("swiftc"),
    interpreters: &["swift"],
    build_manifest: None,
    configuration: |name| matches!(name, "project.yml" | "project.pbxproj"),
    markers: &["Package.swift", "project.yml"],
    dependencies: &[
        "Package.swift",
        "Package.resolved",
        "project.yml",
        "buildServer.json",
    ],
    grammar: |_| LANGUAGE.into(),
};

use codegraph_syntax::Recovery;
use tree_sitter::Tree;
pub fn retry(text: &str, parse: &mut dyn FnMut(&[u8]) -> Option<Tree>) -> Option<(Tree, Recovery)> {
    let view = text.replace("\"/*", "\"/x").replace("prefix +", "prefiX +");
    let offset = view.bytes().zip(text.bytes()).position(|(a, b)| a != b)?;
    let candidate = parse(view.as_bytes())?;
    if candidate.root_node().has_error() {
        return None;
    }
    Some((
        candidate,
        Recovery::at(text, offset, "Swift contextual token"),
    ))
}
