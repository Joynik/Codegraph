pub use tree_sitter_dart::LANGUAGE;
pub const DEPENDENCIES: &[&str] = &["pubspec.yaml"];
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
