pub use tree_sitter_python::LANGUAGE;

pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "python",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["py", "pyi"],
    markers: &["pyproject.toml", "setup.py"],
    dependencies: &[],
    grammar: |_| LANGUAGE.into(),
};
