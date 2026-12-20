pub use tree_sitter_dart::LANGUAGE;
pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
        definitions: &["function_declaration"],
        calls: &["call_expression"],
        guards: &["if_statement"],
        ..Default::default()
    }
}
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "dart",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["dart"],
    query: || codegraph_api::QueryRules {
        ..Default::default()
    },
    idle_seconds: 300,
    native: false,
    adapter: None,
    legacy_receiver: |_| false,
    test_path: |s| s.ends_with("_test.dart"),
    app_dirs: &[],
    compiler: None,
    interpreters: &["dart"],
    build_manifest: None,
    configuration: |name| matches!(name, "pubspec.yaml"),
    markers: &["pubspec.yaml"],
    dependencies: &[
        "pubspec.yaml",
        "pubspec.lock",
        "analysis_options.yaml",
        ".dart_tool/package_config.json",
    ],
    grammar: |_| LANGUAGE.into(),
};
