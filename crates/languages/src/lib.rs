//! Register each provider once. The parser and workspace use the same descriptor.
// The catalog macro resolves these crates at its invocation site.
#[cfg(feature = "css")]
use ::codegraph_css;
#[cfg(feature = "dart")]
use ::codegraph_dart;
#[cfg(feature = "html")]
use ::codegraph_html;
#[cfg(feature = "python")]
use ::codegraph_python;
#[cfg(feature = "rust")]
use ::codegraph_rust;
#[cfg(feature = "swift")]
use ::codegraph_swift;
#[cfg(feature = "typescript")]
use ::codegraph_typescript;

use std::path::Path;
pub type Language = codegraph_api::Provider<tree_sitter::Language>;
/// One catalog supplies grammar, semantic adapter and server policy to each host.
/// HTML and CSS share a single document linking pass.
#[macro_export]
macro_rules! catalog {
    ($consumer:ident) => {
        $consumer! {
            ("rust", codegraph_rust, "rust-lsp", codegraph_rust_lsp, codegraph_rust_semantics),
            ("python", codegraph_python, "python-lsp", codegraph_python_lsp, codegraph_python_semantics),
            ("typescript", codegraph_typescript, "typescript-lsp", codegraph_typescript_lsp, codegraph_typescript_semantics),
            ("swift", codegraph_swift, "swift-lsp", codegraph_swift_lsp, codegraph_swift_semantics),
            ("html", codegraph_html, "html-lsp", codegraph_html_lsp),
            ("css", codegraph_css, "css-lsp", codegraph_css_lsp),
            ("dart", codegraph_dart, "dart-lsp", codegraph_dart_lsp, codegraph_dart_semantics)
        }
    };
}
macro_rules! registry {
    ($(($feature:literal, $module:ident, $server_feature:literal, $server:ident $(, $analysis:ident)?)),+) => {
        pub fn source_rules(path: &Path) -> codegraph_syntax::SourceRules {
            match language(path) {
                $(#[cfg(feature = $feature)] Some($feature) => $module::source_rules(),)+
                _ => Default::default(),
            }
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
    let provider = detect(path);
    path.iter().any(|part| {
        let s = part.to_string_lossy();
        matches!(s.as_ref(), "test" | "tests" | "Tests")
            || provider.is_some_and(|p| (p.test_path)(&s))
    })
}
pub fn app_dir(name: &std::ffi::OsStr) -> bool {
    PROVIDERS
        .iter()
        .any(|p| p.app_dirs.iter().any(|dir| name == *dir))
}
pub fn latin1(path: &Path, data: &[u8]) -> bool {
    source_rules(path).latin1.is_some_and(|check| check(data))
}
pub fn prepare<'a>(path: &Path, text: &'a str) -> std::borrow::Cow<'a, [u8]> {
    source_rules(path)
        .prepare
        .map_or(std::borrow::Cow::Borrowed(text.as_bytes()), |prepare| {
            prepare(path, text)
        })
}
pub fn retry(
    path: &Path,
    text: &str,
    parse: &mut dyn FnMut(&[u8]) -> Option<tree_sitter::Tree>,
) -> Option<(tree_sitter::Tree, codegraph_syntax::Recovery)> {
    source_rules(path).retry?(text, parse)
}

pub fn query(lang: &str) -> codegraph_api::QueryRules {
    provider(lang).map(|p| (p.query)()).unwrap_or_default()
}

/// Configuration names must remain readable even in a reduced build.
pub struct SettingsSchema {
    pub name: &'static str,
    pub nested: bool,
    pub options: &'static [&'static str],
}
pub fn settings() -> impl Iterator<Item = (&'static str, SettingsSchema)> {
    KNOWN.iter().copied().chain(["javascript"]).map(|section| {
        let name = if section == "javascript" {
            "typescript"
        } else {
            section
        };
        let options: &[&str] = match name {
            "typescript" => &["prefer_project_tsc", "trusted_projects"],
            _ => &[],
        };
        (
            section,
            SettingsSchema {
                name,
                nested: name == "swift",
                options,
            },
        )
    })
}
