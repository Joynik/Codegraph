pub use tree_sitter_dart::LANGUAGE;
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "dart",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["dart"],
    markers: &["pubspec.yaml"],
    dependencies: &[
        "pubspec.yaml",
        "pubspec.lock",
        "analysis_options.yaml",
        ".dart_tool/package_config.json",
    ],
    grammar: |_| LANGUAGE.into(),
};
