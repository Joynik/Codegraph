pub use tree_sitter_typescript::{LANGUAGE_TSX, LANGUAGE_TYPESCRIPT};

pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
        incremental_function: Some("function_declaration"),
        incremental_nodes: &[
            "formal_parameters",
            "statement_block",
            "return_statement",
            "expression_statement",
            "call_expression",
            "arguments",
            "number",
            "true",
            "false",
        ],
        definitions: &[
            "function_declaration",
            "method_definition",
            "arrow_function",
        ],
        calls: &[
            "call_expression",
            "jsx_opening_element",
            "jsx_self_closing_element",
        ],
        guards: &["if_statement"],
        ..Default::default()
    }
}
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "typescript",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"],
    query: || codegraph_api::QueryRules {
        hybrid: true,
        resolve_imports: true,
        ..Default::default()
    },
    idle_seconds: 300,
    native: false,
    adapter: None,
    legacy_receiver: |r| matches!(r,codegraph_api::Receiver::Inferred(_,id) if id.name()=="TypeScript"),
    test_path: |s| s == "__tests__" || s.contains(".test.") || s.contains(".spec."),
    app_dirs: &[],
    compiler: Some("tsc"),
    interpreters: &["node", "bun"],
    build_manifest: None,
    configuration: |name| {
        matches!(
            name,
            "package.json"
                | "tsconfig.json"
                | "jsconfig.json"
                | "components.json"
                | "knip.json"
                | "bunfig.toml"
        ) || name.starts_with("tsconfig.") && name.ends_with(".json")
    },
    markers: &["jsconfig.json", "tsconfig.json", "package.json"],
    dependencies: &[
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "node_modules/typescript/package.json",
        "node_modules/.package-lock.json",
        "node_modules/.modules.yaml",
    ],
    grammar: |path| {
        if path.extension().is_some_and(|x| x == "tsx" || x == "jsx") {
            LANGUAGE_TSX.into()
        } else {
            LANGUAGE_TYPESCRIPT.into()
        }
    },
};
