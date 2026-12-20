pub use tree_sitter_python::LANGUAGE;

pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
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
