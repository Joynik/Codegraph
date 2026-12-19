//! Parse a conservative selector subset. Unsupported predicates invalidate
//! the whole selector rather than silently weakening it to a token match.
use super::Element;

pub struct Selector<'a>(Vec<Part<'a>>);
struct Part<'a> {
    direct: bool,
    tag: &'a str,
    tokens: Vec<&'a str>,
}
fn ident(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_')
}
impl<'a> Selector<'a> {
    pub fn parse(s: &'a str) -> Option<Self> {
        if s.len() > 512 {
            return None;
        }
        let mut s = s.trim();
        let mut parts = vec![];
        while !s.is_empty() {
            let direct = s.starts_with('>');
            if direct {
                if parts.is_empty() {
                    return None;
                }
                s = s[1..].trim_start();
            }
            let len = if s.starts_with('*') {
                1
            } else {
                s.find(|c| !ident(c)).unwrap_or(s.len())
            };
            let (tag, rest) = s.split_at(len);
            s = rest;
            let mut tokens = vec![];
            while s.starts_with(['.', '#']) {
                let end = 1 + s[1..].find(|c| !ident(c)).unwrap_or(s.len() - 1);
                if end == 1 {
                    return None;
                }
                tokens.push(&s[..end]);
                s = &s[end..];
            }
            if tag.is_empty() && tokens.is_empty() || parts.len() >= 16 {
                return None;
            }
            if !s.is_empty() && !s.starts_with(char::is_whitespace) && !s.starts_with('>') {
                return None;
            }
            parts.push(Part {
                tag,
                tokens,
                direct,
            });
            s = s.trim_start();
        }
        (!parts.is_empty()).then_some(Self(parts))
    }
    pub fn matches(&self, nodes: &[Element], index: usize, added: Option<&str>) -> bool {
        // Each bit is a selector part still eligible on this ancestor.
        // A descendant step can keep searching if a nearer ancestor cannot
        // satisfy the remaining child combinators (e.g. "a > b c").
        let mut pending = 1u16 << (self.0.len() - 1);
        let mut next = Some(index);
        while let Some(i) = next
            && pending != 0
        {
            let Some(node) = nodes.get(i) else {
                return false;
            };
            let mut up = 0;
            while pending != 0 {
                let j = pending.trailing_zeros() as usize;
                pending &= pending - 1;
                let part = &self.0[j];
                if j + 1 < self.0.len() && !self.0[j + 1].direct {
                    up |= 1 << j;
                }
                if (part.tag.is_empty()
                    || part.tag == "*"
                    || part.tag.eq_ignore_ascii_case(&node.tag))
                    && part.tokens.iter().all(|&t| {
                        node.tokens.iter().any(|v| v == t) || i == index && added == Some(t)
                    })
                {
                    if j == 0 {
                        return true;
                    }
                    up |= 1 << (j - 1);
                }
            }
            next = node.parent.filter(|&p| p < i);
            pending = up;
        }
        false
    }
}
