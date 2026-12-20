//! Register each provider once. The parser and workspace use the same descriptor.
use std::path::Path;
pub type Language = codegraph_api::Provider<tree_sitter::Language>;
/// One catalog supplies grammar, semantic adapter and server policy to each host.
/// HTML and CSS share a single document linking pass.
#[macro_export]
macro_rules! catalog {
    ($consumer:ident) => {
        $consumer! {
            ("rust", codegraph_rust, codegraph_rust_lsp, codegraph_rust_semantics),
            ("python", codegraph_python, codegraph_python_lsp, codegraph_python_semantics),
            ("typescript", codegraph_typescript, codegraph_typescript_lsp, codegraph_typescript_semantics),
            ("swift", codegraph_swift, codegraph_swift_lsp, codegraph_swift_semantics),
            ("html", codegraph_html, codegraph_html_lsp),
            ("css", codegraph_css, codegraph_css_lsp),
            ("dart", codegraph_dart, codegraph_dart_lsp, codegraph_dart_semantics)
        }
    };
}
macro_rules! registry {
    ($(($feature:literal, $module:ident, $server:ident $(, $analysis:ident)?)),+) => {
        pub fn source_rules(path:&Path)->codegraph_syntax::SourceRules{
 match language(path) {$(#[cfg(feature=$feature)] Some($feature)=>$module::source_rules(),)+ _=>Default::default()}
}
pub const KNOWN: &[&str] = &[$($feature),+];
        pub const PROVIDERS: &[Language] = &[$(#[cfg(feature=$feature)] $module::PROVIDER),+];
        pub const LANGUAGES: [&str; PROVIDERS.len()] = [$(#[cfg(feature=$feature)] $module::PROVIDER.name),+];
    };
}
catalog!(registry);
pub fn provider(name: &str) -> Option<&'static Language> {
    PROVIDERS.iter().find(|p| p.name == name)
}
pub fn detect(file: &Path) -> Option<&'static Language> {
    let ext = file.extension()?.to_str()?;
    PROVIDERS.iter().find(|p| p.extensions.contains(&ext))
}
pub fn language(file: &Path) -> Option<&'static str> {
    Some(detect(file)?.name)
}
#[test]
fn every_provider_owns_its_extensions() {
    for p in PROVIDERS {
        assert_eq!(LANGUAGES.iter().filter(|s| **s == p.name).count(), 1);
        for ext in p.extensions {
            let path = format!("x.{ext}");
            let path = Path::new(&path);
            assert_eq!(language(path), Some(p.name));
            tree_sitter::Parser::new()
                .set_language(&(p.grammar)(path))
                .unwrap();
        }
    }
}
#[cfg(all(
    feature = "rust",
    feature = "python",
    feature = "typescript",
    feature = "swift",
    feature = "html",
    feature = "css",
    feature = "dart"
))]
#[test]
fn recognized_extensions_have_a_policy() {
    for ext in [
        "rs", "py", "pyi", "jsx", "tsx", "swift", "dart", "html", "css", "vue", "svelte",
    ] {
        assert!(LANGUAGES.contains(&language(Path::new(&format!("x.{ext}"))).unwrap()));
    }
    assert_eq!(language(Path::new("x.txt")), None);
}

pub fn is_test_file(path: &Path) -> bool {
    path.iter().any(|part| {
        let s = part.to_string_lossy();
        matches!(
            s.as_ref(),
            "test" | "tests" | "Tests" | "__tests__" | "tests.rs"
        ) || s.starts_with("test_")
            || s.contains(".test.")
            || s.contains(".spec.")
            || s.ends_with("Tests.swift")
            || s.ends_with("_test.dart")
    })
}

pub fn latin1(path: &Path, data: &[u8]) -> bool {
    #[cfg(feature = "python")]
    if language(path) == Some("python") {
        return codegraph_python::latin1(data);
    }
    let _ = (path, data);
    false
}

pub fn prepare<'a>(path: &Path, text: &'a str) -> std::borrow::Cow<'a, [u8]> {
    match path.extension().and_then(|v| v.to_str()) {
        #[cfg(feature = "html")]
        Some("html" | "htm") => codegraph_html::prepare(text),
        #[cfg(feature = "css")]
        Some("css") => codegraph_css::prepare(text),
        _ => std::borrow::Cow::Borrowed(text.as_bytes()),
    }
}
pub fn retry(
    path: &Path,
    text: &str,
    parse: &mut dyn FnMut(&[u8]) -> Option<tree_sitter::Tree>,
) -> Option<(tree_sitter::Tree, codegraph_syntax::Recovery)> {
    match language(path)? {
        #[cfg(feature = "rust")]
        "rust" => codegraph_rust::retry(text, parse),
        #[cfg(feature = "swift")]
        "swift" => codegraph_swift::retry(text, parse),
        _ => {
            let _ = (text, parse);
            None
        }
    }
}
