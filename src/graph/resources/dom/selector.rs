//! Bounded static selectors. Reject a whole selector if a predicate is unknown.
use super::Element;
pub struct Selector<'a>(Vec<Part<'a>>);
struct Part<'a> {
    join: char,
    tag: &'a str,
    tests: Vec<Test<'a>>,
}
enum Test<'a> {
    Token(&'a str),
    Attr(&'a str, &'a str, &'a str),
    Group(bool, Vec<Selector<'a>>),
    Position(&'a str, &'a str),
}
fn ident(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_')
}
fn length(s: &str) -> usize {
    s.find(|c| !ident(c)).unwrap_or(s.len())
}
fn delimiter(s: &str, want: char) -> Option<usize> {
    let mut quote = None;
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == '\\' {
            return None;
        }
        if let Some(q) = quote {
            if c == q {
                quote = None
            }
            continue;
        }
        if c == want && depth == 0 {
            return Some(i);
        }
        match c {
            '"' | '\'' => quote = Some(c),
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.checked_sub(1)?,
            _ => {}
        }
    }
    None
}
fn attribute(s: &str) -> Option<Test<'_>> {
    let s = s.trim();
    let (key, v) = s.split_at(length(s));
    if key.is_empty() {
        return None;
    }
    let v = v.trim();
    if v.is_empty() {
        return Some(Test::Attr(key, "", ""));
    }
    let op = ["~=", "|=", "^=", "$=", "*=", "="]
        .into_iter()
        .find(|o| v.starts_with(o))?;
    let value = v[op.len()..].trim();
    let value = if value.starts_with(['\'', '"']) {
        value.get(1..)?.strip_suffix(&value[..1])?
    } else if !value.is_empty() && value.chars().all(ident) {
        value
    } else {
        return None;
    };
    Some(Test::Attr(key, op, value))
}
fn attr_matches(node: &Element, key: &str, op: &str, val: &str) -> bool {
    node.tokens
        .iter()
        .filter_map(|s| s.split_once('='))
        .any(|(k, v)| {
            if !k.eq_ignore_ascii_case(key) {
                return false;
            }
            match op {
                "" => true,
                "=" => v == val,
                "~=" => v.split_ascii_whitespace().any(|w| w == val),
                "|=" => {
                    v == val
                        || v.strip_prefix(val)
                            .is_some_and(|rest| rest.starts_with('-'))
                }
                "^=" => !val.is_empty() && v.starts_with(val),
                "$=" => !val.is_empty() && v.ends_with(val),
                "*=" => !val.is_empty() && v.contains(val),
                _ => false,
            }
        })
}
fn nth(expr: &str, n: usize) -> bool {
    match expr {
        "odd" => n % 2 == 1,
        "even" => n.is_multiple_of(2),
        _ => expr.parse::<usize>() == Ok(n),
    }
}
impl<'a> Selector<'a> {
    pub fn list(s: &'a str) -> Option<Vec<Self>> {
        Self::group(s, 0)
    }
    fn group(mut s: &'a str, depth: usize) -> Option<Vec<Self>> {
        let mut list = vec![];
        while let Some(end) = delimiter(s, ',') {
            list.push(Self::read(&s[..end], depth)?);
            s = &s[end + 1..];
        }
        list.push(Self::read(s, depth)?);
        Some(list)
    }
    pub fn parse(s: &'a str) -> Option<Self> {
        Self::read(s, 0)
    }
    fn read(s: &'a str, depth: usize) -> Option<Self> {
        if s.len() > 512 || depth > 4 {
            return None;
        }
        let mut s = s.trim();
        let mut parts = vec![];
        while !s.is_empty() {
            let mut join = ' ';
            if s.starts_with(['>', '+', '~']) {
                if parts.is_empty() {
                    return None;
                }
                join = s.as_bytes()[0] as char;
                s = s[1..].trim_start();
            }
            let (tag, rest) = s.split_at(if s.starts_with('*') { 1 } else { length(s) });
            s = rest;
            let mut tests = vec![];
            while s.starts_with(['.', '#', '[', ':']) {
                if let Some(v) = s.strip_prefix('[') {
                    let end = delimiter(v, ']')?;
                    tests.push(attribute(&v[..end])?);
                    s = &v[end + 1..];
                } else if let Some(v) = s.strip_prefix(':') {
                    let (name, rest) = v.split_at(length(v));
                    s = rest;
                    match name {
                        "not" | "is" | "where" | "nth-child" | "nth-of-type" => {
                            let v = s.strip_prefix('(')?;
                            let end = delimiter(v, ')')?;
                            let arg = v[..end].trim();
                            if name.starts_with("nth-") {
                                if !matches!(arg, "even" | "odd") && arg.parse::<u32>().is_err() {
                                    return None;
                                }
                                tests.push(Test::Position(name, arg));
                            } else {
                                tests
                                    .push(Test::Group(name == "not", Self::group(arg, depth + 1)?));
                            }
                            s = &v[end + 1..];
                        }
                        "first-child" | "last-child" | "only-child" | "first-of-type"
                        | "last-of-type" | "only-of-type" | "root" => {
                            tests.push(Test::Position(name, ""))
                        }
                        _ => return None,
                    }
                } else {
                    let end = 1 + length(&s[1..]);
                    if end == 1 {
                        return None;
                    }
                    tests.push(Test::Token(&s[..end]));
                    s = &s[end..];
                }
            }
            if tag.is_empty() && tests.is_empty() || parts.len() >= 16 {
                return None;
            }
            if !s.is_empty()
                && !s.starts_with(char::is_whitespace)
                && !s.starts_with(['>', '+', '~'])
            {
                return None;
            }
            parts.push(Part { join, tag, tests });
            s = s.trim_start();
        }
        (!parts.is_empty()).then_some(Self(parts))
    }
    pub fn matches(&self, nodes: &[Element], index: usize, added: Option<&str>) -> bool {
        let mut fuel = 8192;
        self.check(self.0.len() - 1, nodes, index, added, &mut fuel)
            .unwrap_or(false)
    }
    fn check(
        &self,
        j: usize,
        nodes: &[Element],
        i: usize,
        added: Option<&str>,
        fuel: &mut usize,
    ) -> Option<bool> {
        *fuel = fuel.checked_sub(1)?;
        let part = &self.0[j];
        let node = nodes.get(i)?;
        if !(part.tag.is_empty() || part.tag == "*" || part.tag.eq_ignore_ascii_case(&node.tag)) {
            return Some(false);
        }
        for t in &part.tests {
            let ok = match t {
                Test::Token(t) => added == Some(*t) || node.tokens.iter().any(|v| v.as_ref() == *t),
                Test::Attr(k, op, v) => attr_matches(node, k, op, v),
                Test::Group(neg, choices) => {
                    let mut yes = false;
                    for other in choices {
                        if other.check(other.0.len() - 1, nodes, i, added, fuel)? {
                            yes = true;
                            break;
                        }
                    }
                    yes != *neg
                }
                Test::Position("root", _) => node.parent.is_none() && node.tag.as_ref() == "html",
                Test::Position(name, arg) => {
                    let mut before = 0;
                    let mut after = false;
                    for (k, v) in nodes.iter().enumerate() {
                        *fuel = fuel.checked_sub(1)?;
                        if v.parent == node.parent
                            && (!name.ends_with("of-type") || v.tag == node.tag)
                        {
                            if k < i {
                                before += 1
                            } else if k > i {
                                after = true;
                                break;
                            }
                        }
                    }
                    if name.starts_with("first") {
                        before == 0
                    } else if name.starts_with("last") {
                        !after
                    } else if name.starts_with("only") {
                        before == 0 && !after
                    } else {
                        nth(arg, before + 1)
                    }
                }
            };
            if !ok {
                return Some(false);
            }
        }
        if j == 0 {
            return Some(true);
        }
        let mut current = i;
        loop {
            let next = match part.join {
                '+' | '~' => {
                    let mut prev = None;
                    for k in (0..current).rev() {
                        *fuel = fuel.checked_sub(1)?;
                        if nodes[k].parent == node.parent {
                            prev = Some(k);
                            break;
                        }
                    }
                    prev
                }
                _ => nodes[current].parent.filter(|&p| p < current),
            };
            let Some(k) = next else { return Some(false) };
            if self.check(j - 1, nodes, k, None, fuel)? {
                return Some(true);
            }
            if matches!(part.join, '>' | '+') {
                return Some(false);
            }
            current = k;
        }
    }
}
