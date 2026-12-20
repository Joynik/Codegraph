use super::*;
fn script(program: &str, path: &str) -> Option<Target> {
    let lang = match program {
        "python" | "python3" => "python",
        "node" | "bun" => "typescript",
        "dart" => "dart",
        "swift" => "swift",
        _ => return None,
    };
    (compilation::safe(path) && language(Path::new(path)) == Some(lang))
        .then(|| Target::Script(path.into()))
}

// Literal child-process commands only. Never expand a shell string.
pub(super) fn subprocess(text: &str, args: Node, lang: &str) -> Option<Role> {
    let first = args.named_child(0)?;
    let (program, argv, skip) = if lang == "python" {
        if first.kind() != "list" {
            return None;
        }
        (first.named_child(0)?, first, 1)
    } else {
        let array = args.named_child(1)?;
        if array.kind() != "array" {
            return None;
        }
        (first, array, 0)
    };
    let mut input = false;
    let mut output = false;
    for option in children(args).skip(if lang == "python" { 1 } else { 2 }) {
        let (key, value) = raw(text, option).split_once('=')?;
        match (key.trim(), value.trim()) {
            ("stdin", "subprocess.PIPE") | ("input", _) => input = true,
            ("stdout", "subprocess.PIPE") | ("capture_output", "True") => output = true,
            ("check" | "text" | "timeout", _) => {}
            _ => return None,
        }
    }
    let mut params = children(argv).skip(skip);
    let target = script(
        literal(raw(text, program))?,
        literal(raw(text, params.next()?))?,
    )?;
    let mut args = vec![];
    for param in params.take(64) {
        if matches!(param.kind(), "list_splat" | "spread_element") {
            break;
        }
        args.push(extract::coordinates(text, param))
    }
    Some(Start {
        target,
        args,
        input,
        output,
    })
}

pub(super) fn command(text: &str, n: Node) -> Option<Role> {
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
                    Some("python" | "python3" | "node" | "dart" | "swift" | "bun") => {
                        let script = literal(raw(text, *params.first()?))?;
                        (self::script(program?, script)?, 1)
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
