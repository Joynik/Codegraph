use codegraph_bridge_ffi::Target;
use codegraph_bridge_ffi::{Role, Role::*, collect::*};
use codegraph_syntax as extract;
use codegraph_syntax::raw;
use codegraph_syntax::{ancestors, field, walk};
use tree_sitter::Node;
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
fn ffi(text: &str, n: Node) -> Option<Role> {
    let head = raw(text, n).split('{').next()?;
    if n.kind() == "function_item"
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

fn command(text: &str, n: Node) -> Option<Role> {
    let first = n.child_by_field_name("arguments")?.named_child(0)?;
    let program = literal(raw(text, first));
    let mut current = n;
    let mut params = vec![];
    let (mut input, mut output) = (false, false);
    for _ in 0..48 {
        let member = current
            .parent()
            .filter(|v| v.kind() == "field_expression")?;
        current = member.parent().filter(|v| v.kind() == "call_expression")?;
        let args = current.child_by_field_name("arguments")?;
        match field(text, member, "field")? {
            "arg" => params.push(args.named_child(0)?),
            "args" => {
                let array = args.named_child(0)?;
                if array.kind() != "array_expression" || array.named_child_count() > 128 {
                    return None;
                }
                params.extend(children(array))
            }
            "stdin" => input = raw(text, args).ends_with("Stdio::piped())"),
            "stdout" => output = raw(text, args).ends_with("Stdio::piped())"),
            "spawn" | "output" | "status" => {
                output |= field(text, member, "field") == Some("output");
                let (target, start) = match program {
                    Some("open" | "/usr/bin/open") => {
                        let pos = params
                            .iter()
                            .position(|v| literal(raw(text, *v)) == Some("-a"))?;
                        let bundle = raw(text, *params.get(pos + 1)?).trim_start_matches('&');
                        if !identifier(bundle) {
                            return None;
                        }
                        let start = params
                            .iter()
                            .position(|v| literal(raw(text, *v)) == Some("--args"))
                            .map_or(params.len(), |p| p + 1);
                        let block = ancestors(n).find(|a| a.kind() == "block")?;
                        let mut installers = vec![];
                        walk(block, |call| {
                            if call.kind() == "call_expression"
                                && call.end_byte() <= n.start_byte()
                                && let Some(arg) = call
                                    .child_by_field_name("arguments")
                                    .and_then(|a| a.named_child(0))
                                && raw(text, arg).trim_start_matches('&') == bundle
                                && let Some(fun) = call.child_by_field_name("function")
                            {
                                installers.push(extract::coordinates(
                                    text,
                                    fun.child_by_field_name("name").unwrap_or(fun),
                                ));
                            }
                        });
                        if installers.is_empty() {
                            return None;
                        }
                        (Target::Bundle(installers), start)
                    }
                    Some(_) => {
                        let script = literal(raw(text, *params.first()?))?;
                        (codegraph_bridge_ffi::collect::script(program?, script)?, 1)
                    }
                    None if identifier(raw(text, first).trim_start_matches('&')) => {
                        (Target::Compiled, 0)
                    }
                    _ => return None,
                };
                let args = params
                    .iter()
                    .skip(start)
                    .take(64)
                    .map(|v| extract::coordinates(text, *v))
                    .collect();
                return Some(Start {
                    target,
                    args,
                    input,
                    output,
                });
            }
            "current_dir" if program.is_some() => return None,
            _ => {}
        }
    }
    None
}
fn call(text: &str, n: Node) -> Option<Role> {
    let fun = n
        .child_by_field_name("function")
        .or_else(|| n.named_child(0))?;
    let name = raw(text, fun);
    if matches!(
        name,
        "Command::new" | "std::process::Command::new" | "tokio::process::Command::new"
    ) {
        return command(text, n);
    }
    let args = n.child_by_field_name("arguments")?;
    match name {
        "serde_json::to_writer" | "serde_json::to_writer_pretty" => {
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
        _ => codegraph_bridge_ffi::collect::call(text, n),
    }
}
pub fn observe(text: &str, n: Node) -> Option<Role> {
    match n.kind() {
        "struct_item" => rust_schema(text, n),
        "function_item" | "function_signature_item" => ffi(text, n),
        "call_expression" | "call" => call(text, n),
        _ => None,
    }
}
