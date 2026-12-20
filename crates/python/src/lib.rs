pub use tree_sitter_python::LANGUAGE;

pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
        module: Some(python_module),
        incremental_function: Some("function_definition"),
        incremental_nodes: &[
            "parameters",
            "block",
            "expression_statement",
            "return_statement",
            "call",
            "argument_list",
            "integer",
            "true",
            "false",
            "pass_statement",
            "none",
        ],
        definitions: &["function_definition"],
        calls: &["call"],
        guards: &["if_statement"],
        latin1: Some(latin1),
        ..Default::default()
    }
}
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "python",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["py", "pyi"],
    query: || codegraph_api::QueryRules {
        immediate_callbacks: true,
        effect_detail: true,
        unique_sites: true,
        ..Default::default()
    },
    idle_seconds: 30,
    native: false,
    adapter: None,
    legacy_receiver: |r| matches!(r,codegraph_api::Receiver::Inferred(_,id) if id.name()=="Python"),
    test_path: |s| s.starts_with("test_"),
    app_dirs: &[],
    compiler: None,
    interpreters: &["python", "python3"],
    build_manifest: None,
    configuration: |name| {
        matches!(
            name,
            "pyproject.toml"
                | "ty.toml"
                | "uv.lock"
                | "poetry.lock"
                | "pdm.lock"
                | "Pipfile.lock"
                | "Pipfile"
                | "requirements-dev.txt"
                | "constraints.txt"
                | "ruff.toml"
                | "setup.cfg"
                | "requirements.txt"
        )
    },
    markers: &["pyproject.toml", "setup.py"],
    dependencies: &[],
    grammar: |_| LANGUAGE.into(),
};

pub fn latin1(data: &[u8]) -> bool {
    data.split(|b| *b == b'\n').take(2).any(|line| {
        let s = String::from_utf8_lossy(line);
        let s = s.trim_start();
        s.starts_with('#')
            && s.split_once("coding").is_some_and(|(_, v)| {
                let Some(v) = v.strip_prefix([':', '=']) else {
                    return false;
                };
                matches!(
                        v.trim_start()
                            .split(|c: char| !c.is_ascii_alphanumeric()
                                && !matches!(c, '_' | '-' | '.'))
                            .next()
                            .unwrap_or("")
                            .to_ascii_lowercase()
                            .as_str(),
                        "latin-1" | "latin1" | "iso-8859-1" | "iso8859-1"
                    )
            })
    })
}

fn python_module(path: &std::path::Path) -> Option<&str> {
    match path.file_stem()?.to_str()? {
        "__init__" => path.parent()?.file_name()?.to_str(),
        name => Some(name),
    }
}
