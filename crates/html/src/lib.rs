pub use tree_sitter_html::LANGUAGE;

pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "html",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["html", "htm", "vue", "svelte"],
    markers: &[],
    dependencies: &[],
    grammar: |_| LANGUAGE.into(),
};
