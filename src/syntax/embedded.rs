//! Grammar adapters use a byte-for-byte view. Consumers always slice the
//! original source, including embedded regions and all diagnostic locations.
use std::{borrow::Cow, path::Path};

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
pub(super) fn prepare<'a>(path: &Path, text: &'a str) -> Cow<'a, [u8]> {
    let mut view = View(Cow::Borrowed(text.as_bytes()));
    match path.extension().and_then(|v| v.to_str()) {
        Some("html" | "htm") => html(text, &mut view),
        Some("css") => css(text, &mut view),
        _ => {}
    }
    view.0
}
fn tag_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote = None;
    for (j, &c) in bytes.iter().enumerate().skip(start) {
        match quote {
            Some(q) if q == c => quote = None,
            None if matches!(c, b'\'' | b'"') => quote = Some(c),
            None if c == b'>' => return Some(j + 1),
            _ => {}
        }
    }
    None
}
fn html(text: &str, view: &mut View) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'<' {
            if bytes[i] == b'>' {
                view.cover(i, i + 1, b' ');
            }
            i += 1;
            continue;
        }
        if bytes[i..].starts_with(b"<!--") {
            let Some(end) = text[i + 4..].find("-->") else {
                break;
            };
            i += end + 7;
            continue;
        }
        let Some(&ch) = bytes.get(i + 1) else { break };
        if !ch.is_ascii_alphabetic() && !matches!(ch, b'/' | b'!' | b'?') {
            view.cover(i, i + 1, b' ');
            i += 1;
            continue;
        }
        let Some(end) = tag_end(bytes, i + 1) else {
            break;
        };
        let name = bytes[i + 1..end]
            .split(|c| c.is_ascii_whitespace() || matches!(c, b'/' | b'>'))
            .next()
            .unwrap_or_default();
        i = end;
        let opaque = name.eq_ignore_ascii_case(b"textarea") || name.eq_ignore_ascii_case(b"title");
        if !opaque && !name.eq_ignore_ascii_case(b"style") && !name.eq_ignore_ascii_case(b"script")
        {
            continue;
        }
        let close = text[i..]
            .match_indices("</")
            .map(|(off, _)| i + off)
            .find(|&k| {
                let rest = &bytes[k + 2..];
                rest.get(..name.len())
                    .is_some_and(|n| n.eq_ignore_ascii_case(name))
                    && rest
                        .get(name.len())
                        .is_some_and(|c| c.is_ascii_whitespace() || *c == b'>')
            });
        let stop = close.unwrap_or(bytes.len());
        if opaque && stop > i {
            view.cover(i, stop, b' ');
        }
        i = stop;
    }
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
