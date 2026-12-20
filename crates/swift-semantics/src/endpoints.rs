use codegraph_bridge_ffi::{Role, Role::*, collect::*};
use codegraph_syntax::raw;
use codegraph_syntax::{ancestors, field};
use tree_sitter::Node;
fn swift_schema(text: &str, n: Node) -> Option<Role> {
    let body = n.child_by_field_name("body")?;
    let head = &text[n.start_byte()..body.start_byte()];
    if !head
        .split(|c: char| !c.is_alphanumeric())
        .any(|s| matches!(s, "Decodable" | "Codable"))
    {
        return None;
    }
    let mut keys = vec![];
    for item in children(body) {
        if item.kind() == "class_declaration" && field(text, item, "name") == Some("CodingKeys") {
            keys.clear();
            for row in
                children(item.child_by_field_name("body")?).filter(|v| v.kind() == "enum_entry")
            {
                for entry in raw(text, row).strip_prefix("case ")?.split(',') {
                    let key = match entry.split_once('=') {
                        Some((_, s)) => literal(s)?,
                        None => entry.trim(),
                    };
                    keys.push(key.into());
                }
            }
            break;
        }
        if item.kind() == "property_declaration"
            && !raw(text, item).contains('{')
            && let Some(id) = item
                .child_by_field_name("name")
                .and_then(|v| v.child_by_field_name("bound_identifier"))
        {
            keys.push(raw(text, id).into());
        }
    }
    Some(Schema {
        name: field(text, n, "name")?.into(),
        keys,
        flatten: vec![],
        encode: false,
    })
}

fn ffi(text: &str, n: Node) -> Option<Role> {
    // Swift's grammar can wrap a bodyless foreign declaration in ERROR.
    // Use only the explicit ABI attribute and an adjacent function signature.
    let declaration = n.parent()?.parent()?;
    let signature = raw(text, declaration);
    if !matches!(declaration.kind(), "function_declaration" | "ERROR")
        || !signature.contains("func ")
    {
        return None;
    }
    let attr = raw(text, n);
    let (tag, value) = attr.split_once('(')?;
    let name = literal(value.strip_suffix(')')?)?;
    if !identifier(name) {
        return None;
    }
    match tag {
        "@_cdecl" => Some(Export(name.into())),
        "@_silgen_name" if !signature.contains('{') => Some(Import(name.into())),
        _ => None,
    }
}
fn call(text: &str, n: Node) -> Option<Role> {
    let fun = n
        .child_by_field_name("function")
        .or_else(|| n.named_child(0))?;
    let name = raw(text, fun);
    let value = raw(text, n);
    let value = ["try ", "try? ", "try! "]
        .iter()
        .find_map(|prefix| value.strip_prefix(prefix))
        .unwrap_or(value);
    if value.starts_with("JSONDecoder().decode(") && raw(text, n).contains("Data(contentsOf:") {
        let ty = value
            .strip_prefix("JSONDecoder().decode(")?
            .trim_start()
            .split_once(".self")?
            .0;
        return identifier(ty).then(|| Decode(ty.into()));
    }
    if name == "readLine" {
        return Some(Input);
    }
    if name == "print" {
        return Some(Output);
    }
    None
}
fn index(text: &str, n: Node) -> Option<Role> {
    let (base, pos) = raw(text, n).strip_suffix(']')?.rsplit_once('[')?;
    let i = pos.parse::<usize>().ok()?;
    let slot = match base {
        "CommandLine.arguments" => i.checked_sub(1)?,

        v if identifier(v) => {
            let f = ancestors(n).find(|p| p.kind() == "function_declaration")?;
            let block = f.child_by_field_name("body")?;
            if !children(block).flat_map(children).take(128).any(|p| {
                p.kind() == "property_declaration"
                    && p.end_byte() <= n.start_byte()
                    && raw(text, p).split_once('=').is_some_and(|(lhs, rhs)| {
                        lhs.trim().strip_prefix("let ") == Some(v)
                            && rhs.trim() == "CommandLine.arguments"
                    })
            }) {
                return None;
            }
            i.checked_sub(1)?
        }
        _ => return None,
    };
    (slot < 64).then_some(Arg(slot))
}

pub fn observe(text: &str, n: Node) -> Option<Role> {
    match n.kind() {
        "class_declaration" => swift_schema(text, n),
        "function_declaration"
            if field(text, n, "name") == Some("main")
                && ancestors(n).any(|a| {
                    a.kind() == "class_declaration" && raw(text, a).starts_with("@main")
                }) =>
        {
            Some(Entry)
        }
        "attribute" => ffi(text, n),
        "subscript" | "subscript_expression" => index(text, n),
        "call_expression" if raw(text, n).ends_with(']') => index(text, n),
        "call_expression" | "call" => call(text, n),
        _ => None,
    }
}
