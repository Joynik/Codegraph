pub use tree_sitter_css::LANGUAGE;

pub fn source_rules() -> codegraph_syntax::SourceRules {
    codegraph_syntax::SourceRules {
        prepare: Some(|_, text| prepare(text)),
        ..Default::default()
    }
}
pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "css",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["css"],
    query: || codegraph_api::QueryRules {
        ..Default::default()
    },
    idle_seconds: 30,
    native: false,
    adapter: None,
    legacy_receiver: |_| false,
    test_path: |_| false,
    app_dirs: &[],
    compiler: None,
    interpreters: &[],
    build_manifest: None,
    configuration: |_| false,
    markers: &[],
    dependencies: &[],
    grammar: |_| LANGUAGE.into(),
};

use std::borrow::Cow;

struct View<'a>(Cow<'a, [u8]>);
impl View<'_> {
    fn cover(&mut self, start: usize, end: usize, byte: u8) {
        for v in &mut self.0.to_mut()[start..end] {
            if !matches!(*v, b'\r' | b'\n') {
                *v = byte;
            }
        }
    }
}
pub fn prepare(text: &str) -> Cow<'_, [u8]> {
    let mut view = View(Cow::Borrowed(text.as_bytes()));
    css(text, &mut view);
    view.0
}
fn css(text: &str, view: &mut View) {
    let bytes = text.as_bytes();
    if !text.contains("@custom-variant") && !text.contains("*zoom") && text.is_ascii() {
        return;
    }
    let mut i = 0;
    while i < bytes.len() {
        let rest = &bytes[i..];
        if rest.starts_with(b"/*") {
            let Some(end) = text[i + 2..].find("*/") else {
                break;
            };
            i += end + 4;
            continue;
        }
        if matches!(bytes[i], b'\'' | b'"') {
            let q = bytes[i];
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                i += 1;
                if c == q {
                    break;
                }
                if c == b'\\' {
                    i += 1;
                }
            }
            continue;
        }
        if rest.starts_with(b"@custom-variant")
            && rest.get(15).is_some_and(u8::is_ascii_whitespace)
            && let Some(n) = rest.iter().position(|c| matches!(c, b';' | b'{' | b'}'))
            && rest[n] == b';'
        {
            let body = text[i + 15..i + n].trim();
            if body.ends_with(')')
                && let Some(open) = text[i..i + n].find('(')
                && !text[i + 15..i + open].trim().is_empty()
                && body.matches('(').count() == body.matches(')').count()
            {
                view.cover(i + open, i + n, b' ');
                i += n + 1;
                continue;
            }
        }
        if rest.starts_with(b"*zoom") && text[i + 5..].trim_start().starts_with(':') {
            view.cover(i, i + 1, b' ');
        }
        if rest.starts_with(b"symbols")
            && text[i + 7..].trim_start().starts_with(':')
            && let Some(len) = rest.iter().position(|c| matches!(c, b';' | b'}' | b'{'))
        {
            let val = &text[i..i + len];
            if !val.is_ascii() && !val.contains(['(', '/', '\\']) {
                for (off, c) in val.char_indices().filter(|(_, c)| !c.is_ascii()) {
                    view.cover(i + off, i + off + c.len_utf8(), b'x');
                }
            }
            i += len;
            continue;
        }
        i += 1;
    }
}
