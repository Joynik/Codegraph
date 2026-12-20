pub use tree_sitter_css::LANGUAGE;

pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "css",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["css"],
    markers: &[],
    dependencies: &[],
    grammar: |_| LANGUAGE.into(),
};
