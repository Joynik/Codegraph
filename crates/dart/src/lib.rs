pub use tree_sitter_dart::LANGUAGE;
pub fn visible(spec: &str, symbol: &str) -> bool {
    if symbol.starts_with('_') {
        return false;
    }
    let mut show = None;
    for token in spec.split([',', ' ', '\n', '\t', '\r']).skip(1) {
        match token {
            "show" => {
                if show == Some(false) {
                    return false;
                }
                show = Some(false);
            }
            "hide" => {
                if show == Some(false) {
                    return false;
                }
                show = None;
            }
            t if t == symbol => {
                if show.is_some() {
                    show = Some(true)
                } else {
                    return false;
                }
            }
            _ => {}
        }
    }
    show != Some(false)
}

pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "dart",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["dart"],
    markers: &["pubspec.yaml"],
    dependencies: &[
        "pubspec.yaml",
        "pubspec.lock",
        "analysis_options.yaml",
        ".dart_tool/package_config.json",
    ],
    grammar: |_| LANGUAGE.into(),
};
