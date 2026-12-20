use codegraph_server_policy::Policy;
pub fn policy(lang: &str) -> Policy {
    let mut p = Policy::default();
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
    match lang {
        "rust" => {
            p.native = true;
            p.occurrences = Some((256, &["identifier", "field_identifier"]));
        }
        _ => {}
    }
    p
}
pub fn occurrence_kinds(lang: &str, files: usize) -> Option<&'static [&'static str]> {
    let (min, kinds) = policy(lang).occurrences?;
    (files >= min).then_some(kinds)
}
pub const GENERIC_SERVERS: [&str; 3] = ["html", "css", "dart"];
