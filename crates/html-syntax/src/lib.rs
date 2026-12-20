use codegraph_api::Relation;
use codegraph_syntax::{coordinates, emit, raw};
use tree_sitter::Node;
pub struct Tag<'a> {
    pub inline: bool,
    pub href: Option<(&'static str, Node<'a>)>,
}
pub fn tag<'a>(text: &str, n: Node<'a>, relations: &mut Vec<Relation>) -> Option<Tag<'a>> {
    if !matches!(n.kind(), "start_tag" | "self_closing_tag") {
        return None;
    }
    let tag = n.named_child(0)?;
    let tag = raw(text, tag).to_ascii_lowercase();

    let mut executable = true;
    let mut src = None;
    let mut href = None;
    let mut sheet = false;
    let mut cursor = n.walk();
    for attr in n
        .named_children(&mut cursor)
        .filter(|a| a.kind() == "attribute")
    {
        let (Some(key), Some(mut v)) = (attr.named_child(0), attr.named_child(1)) else {
            continue;
        };
        if v.kind() == "quoted_attribute_value" {
            let Some(inner) = v.named_child(0) else {
                continue;
            };
            v = inner;
        }
        let value = raw(text, v);
        match raw(text, key).to_ascii_lowercase().as_str() {
            "rel" => {
                sheet = value
                    .split_ascii_whitespace()
                    .any(|s| s.eq_ignore_ascii_case("stylesheet"))
            }
            "href" => href = Some(v),
            "src" if tag == "script" => src = Some(v),
            "type" if tag == "script" => {
                executable = matches!(
                    value
                        .split(';')
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_ascii_lowercase()
                        .as_str(),
                    "" | "module"
                        | "text/javascript"
                        | "application/javascript"
                        | "text/ecmascript"
                        | "application/ecmascript"
                )
            }
            "id" => emit(relations, "dom-id", &format!("#{value}"), v, text, (0, 0)),
            "class" => {
                let (mut line, mut column) = coordinates(text, v);
                let mut previous = 0;
                for word in value.split_ascii_whitespace() {
                    let offset = word.as_ptr() as usize - value.as_ptr() as usize;
                    for c in value[previous..offset].chars() {
                        if c == '\n' {
                            line += 1;
                            column = 1;
                        } else {
                            column += 1;
                        }
                    }
                    previous = offset;
                    relations.push(Relation {
                        kind: "dom-class".into(),
                        symbol: format!(".{word}"),
                        detail: String::new(),
                        line,
                        column,
                    });
                }
            }
            _ => {}
        }
    }
    if let Some(v) = src
        && executable
    {
        emit(relations, "script", raw(text, v), v, text, (0, 0));
    }

    let kind = match tag.as_str() {
        "link" if sheet => Some("stylesheet"),
        "base" => Some("base-url"),
        "a" => Some("hyperlink"),
        _ => None,
    };
    Some(Tag {
        inline: executable && src.is_none(),
        href: kind.zip(href),
    })
}
