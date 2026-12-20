pub use tree_sitter_swift::LANGUAGE;
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "swift",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["swift"],
    markers: &["Package.swift", "project.yml"],
    dependencies: &[
        "Package.swift",
        "Package.resolved",
        "project.yml",
        "buildServer.json",
    ],
    grammar: |_| LANGUAGE.into(),
};
