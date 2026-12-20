use codegraph_server_policy::Policy;
pub fn policy(lang: &str) -> Policy {
    if lang == "swift" {
        return codegraph_swift_lsp::policy();
    }
    if lang == "typescript" {
        return codegraph_typescript_lsp::policy();
    }
    if lang == "python" {
        return codegraph_python_lsp::policy();
    }
    if lang == "html" {
        return codegraph_html_lsp::policy();
    }
    if lang == "css" {
        return codegraph_css_lsp::policy();
    }
    if lang == "dart" {
        return codegraph_dart_lsp::policy();
    }
    if lang == "rust" {
        return codegraph_rust_lsp::policy();
    }
    Policy::default()
}
pub fn occurrence_kinds(lang: &str, files: usize) -> Option<&'static [&'static str]> {
    let (min, kinds) = policy(lang).occurrences?;
    (files >= min).then_some(kinds)
}
pub const GENERIC_SERVERS: [&str; 3] = ["html", "css", "dart"];
