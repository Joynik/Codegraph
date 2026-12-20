use codegraph_bridge_ffi::{Role, Role::*, collect::*};
use codegraph_syntax as extract;
use codegraph_syntax::ancestors;
use codegraph_syntax::raw;
use tree_sitter::Node;
fn subprocess(text: &str, args: Node) -> Option<Role> {
    let first = args.named_child(0)?;
    let (program, argv, skip) = {
        if first.kind() != "list" {
            return None;
        }
        (first.named_child(0)?, first, 1)
    };
    let mut input = false;
    let mut output = false;
    for option in children(args).skip(1) {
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

fn call(text: &str, n: Node) -> Option<Role> {
    let fun = n
        .child_by_field_name("function")
        .or_else(|| n.named_child(0))?;
    let name = raw(text, fun);
    let args = n.child_by_field_name("arguments")?;
    let path = || fingerprint(raw(text, args.named_child(0)?));
    match name {
        "subprocess.run" | "subprocess.Popen" => subprocess(text, args),
        "open" => {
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
        _ if (name.ends_with(".bind") || name.ends_with(".connect")) => {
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
        _ => codegraph_bridge_ffi::collect::call(text, n),
    }
}
pub fn observe(text: &str, n: Node) -> Option<Role> {
    match n.kind() {
        "subscript" | "subscript_expression" => {
            let (base, pos) = raw(text, n).strip_suffix(']')?.rsplit_once('[')?;
            let slot = pos.parse::<usize>().ok()?.checked_sub(1)?;
            (base == "sys.argv" && slot < 64).then_some(Arg(slot))
        }
        "call_expression" | "call" => call(text, n),
        _ => None,
    }
}
