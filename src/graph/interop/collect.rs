use super::*;
use crate::syntax::{ancestors, field, raw, walk};
use Role::*;
use tree_sitter::Node;

fn children(n: Node) -> impl Iterator<Item = Node> {
    (0..n.named_child_count())
        .filter_map(move |i| n.named_child(i as u32))
        .filter(|v| !v.is_extra())
}
fn literal(s: &str) -> Option<&str> {
    let s = s.trim();
    let q = s.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    s.strip_prefix(q)?
        .strip_suffix(q)
        .filter(|v| !v.contains([q, '\\', '$']) && !v.is_empty() && v.len() <= 512)
}
fn identifier(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_')
}
fn fingerprint(s: &str) -> Option<u128> {
    let path = literal(s)?;
    (!path.contains("..") && !path.contains("://"))
        .then(|| xxhash_rust::xxh3::xxh3_128(path.as_bytes()))
}
fn attr<'a>(text: &'a str, n: Node) -> impl Iterator<Item = &'a str> {
    std::iter::successors(n.prev_named_sibling(), |p| p.prev_named_sibling())
        .take(16)
        .take_while(|p| p.kind() == "attribute_item")
        .map(|p| raw(text, p))
}
fn rust_schema(text: &str, n: Node) -> Option<Role> {
    if !attr(text, n).any(|s| {
        s.starts_with("#[derive(")
            && s.split(|c: char| !c.is_alphanumeric())
                .any(|s| s == "Serialize")
    }) {
        return None;
    }
    if attr(text, n).any(|s| s.contains("rename_all")) {
        return None;
    }
    let mut keys = vec![];
    let mut flatten = vec![];
    for f in children(n.child_by_field_name("body")?).filter(|v| v.kind() == "field_declaration") {
        let mut name = field(text, f, "name")?;
        let mut skip = false;
        for a in attr(text, f).filter_map(|s| s.strip_prefix("#[serde(")?.strip_suffix(")]")) {
            match a.trim() {
                "skip" | "skip_serializing" => skip = true,
                "flatten" => {
                    let ty = field(text, f, "type")?
                        .split_whitespace()
                        .last()?
                        .rsplit("::")
                        .next()?
                        .trim_start_matches('&');
                    if !identifier(ty) {
                        return None;
                    }
                    flatten.push(ty.into());
                    skip = true;
                }
                v if v.starts_with("rename") => name = literal(v.split_once('=')?.1)?,
                _ => {}
            }
        }
        if !skip {
            keys.push(name.into())
        }
    }
    Some(Schema {
        name: field(text, n, "name")?.into(),
        keys,
        flatten,
        encode: true,
    })
}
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
    let head = raw(text, n).split('{').next()?;
    if n.kind() == "attribute" {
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
        return match tag {
            "@_cdecl" => Some(Export(name.into())),
            "@_silgen_name" if !signature.contains('{') => Some(Import(name.into())),
            _ => None,
        };
    } else if n.kind() == "function_item"
        && head.contains("extern \"C\"")
        && attr(text, n).any(|a| matches!(a, "#[no_mangle]" | "#[unsafe(no_mangle)]"))
    {
        return Some(Export(field(text, n, "name")?.into()));
    } else if n.kind() == "function_signature_item"
        && ancestors(n).any(|a| {
            a.kind() == "foreign_mod_item"
                && raw(text, a)
                    .trim_start_matches("unsafe ")
                    .starts_with("extern \"C\"")
        })
    {
        let name = attr(text, n)
            .find_map(|s| {
                literal(
                    s.strip_prefix("#[link_name")?
                        .split_once('=')?
                        .1
                        .strip_suffix(']')?,
                )
            })
            .or_else(|| field(text, n, "name"))?;
        return Some(Import(name.into()));
    }
    None
}

mod process;
use process::{command, subprocess};
fn call(text: &str, n: Node, lang: &str) -> Option<Role> {
    let fun = n
        .child_by_field_name("function")
        .or_else(|| n.named_child(0))?;
    let name = raw(text, fun);
    if lang == "rust"
        && matches!(
            name,
            "Command::new" | "std::process::Command::new" | "tokio::process::Command::new"
        )
    {
        return command(text, n);
    }
    if lang == "swift" {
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
        return None;
    }
    let args = n.child_by_field_name("arguments")?;
    let path = || fingerprint(raw(text, args.named_child(0)?));
    match name {
        "subprocess.run" | "subprocess.Popen" if lang == "python" => subprocess(text, args, lang),
        "child_process.spawn" | "child_process.execFile" if lang == "typescript" => {
            subprocess(text, args, lang)
        }
        "serde_json::to_writer" | "serde_json::to_writer_pretty" if lang == "rust" => {
            let function = ancestors(n).find(|v| v.kind() == "function_item")?;
            let var = raw(text, args.named_child(0)?).trim_start_matches("&mut ");
            let mut persisted = false;
            if identifier(var) {
                walk(function, |other| {
                    if other.kind() == "call_expression"
                        && other.start_byte() > n.end_byte()
                        && let Some(fun) = other.child_by_field_name("function")
                        && field(text, fun, "field") == Some("persist")
                        && field(text, fun, "value") == Some(var)
                    {
                        persisted = true;
                    }
                });
            }
            if persisted { Some(PersistJson) } else { None }
        }
        "std::fs::write" | "fs::write" | "fs.writeFile" | "fs.writeFileSync" => {
            Some(Write(path()?))
        }
        "std::fs::read"
        | "std::fs::read_to_string"
        | "fs::read"
        | "fs::read_to_string"
        | "fs.readFile"
        | "fs.readFileSync" => Some(Read(path()?)),
        "open" if lang == "python" => {
            let mode = match args.named_child(1) {
                Some(v) => literal(raw(text, v))?,
                None => "r",
            };
            if mode.starts_with(['w', 'a', 'x']) {
                Some(Write(path()?))
            } else if mode.starts_with('r') {
                Some(Read(path()?))
            } else {
                None
            }
        }
        "input" | "sys.stdin.read" | "sys.stdin.readline" | "stdin.readLineSync" => Some(Input),
        "print" | "sys.stdout.write" | "process.stdout.write" | "console.log" | "stdout.write" => {
            Some(Output)
        }
        "UnixListener::bind" | "std::os::unix::net::UnixListener::bind" => Some(Listen(path()?)),
        "UnixStream::connect"
        | "std::os::unix::net::UnixStream::connect"
        | "net.connect"
        | "net.createConnection" => Some(Connect(path()?)),
        _ if lang == "python" && (name.ends_with(".bind") || name.ends_with(".connect")) => {
            let receiver = name.rsplit_once('.')?.0;
            if !identifier(receiver) {
                return None;
            }
            let scope =
                ancestors(n).find(|v| matches!(v.kind(), "function_definition" | "module"))?;
            let prefix = &text[scope.start_byte()..n.start_byte()];
            if !prefix.lines().rev().take(96).any(|s| {
                s.split_once('=').is_some_and(|(v, r)| {
                    v.trim() == receiver && r.trim().starts_with("socket.socket(socket.AF_UNIX")
                })
            }) {
                return None;
            }
            if name.ends_with(".bind") {
                Some(Listen(path()?))
            } else {
                Some(Connect(path()?))
            }
        }
        _ => None,
    }
}

fn index(text: &str, n: Node, lang: &str) -> Option<Role> {
    let (base, pos) = raw(text, n).strip_suffix(']')?.rsplit_once('[')?;
    let i = pos.parse::<usize>().ok()?;
    let slot = match (lang, base) {
        ("python", "sys.argv") | ("swift", "CommandLine.arguments") => i.checked_sub(1)?,
        ("typescript", "process.argv") => i.checked_sub(2)?,
        ("swift", v) if identifier(v) => {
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
pub(in crate::graph) fn observe(m: &mut Module, text: &str, n: Node, lang: &str) {
    if m.endpoints.len() > LIMIT {
        return;
    }
    let role = match n.kind() {
        "struct_item" => rust_schema(text, n),
        "class_declaration" if lang == "swift" => swift_schema(text, n),
        "function_declaration"
            if lang == "swift"
                && field(text, n, "name") == Some("main")
                && ancestors(n).any(|a| {
                    a.kind() == "class_declaration" && raw(text, a).starts_with("@main")
                }) =>
        {
            Some(Entry)
        }
        "function_item" | "function_signature_item" => ffi(text, n),
        "attribute" if lang == "swift" => ffi(text, n),
        "subscript" | "subscript_expression" => index(text, n, lang),
        "call_expression" if lang == "swift" && raw(text, n).ends_with(']') => index(text, n, lang),
        "call_expression" | "call" => call(text, n, lang),
        _ => None,
    };
    if let Some(role) = role {
        let (line, column) = extract::coordinates(text, n);
        m.endpoints.push(Endpoint { line, column, role });
    }
}
