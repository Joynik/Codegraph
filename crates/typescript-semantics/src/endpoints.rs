use codegraph_bridge_ffi::{Role, Role::*, collect::*};
use codegraph_syntax as extract;
use codegraph_syntax::raw;
use tree_sitter::Node;
fn subprocess(text: &str, args: Node) -> Option<Role> {
    let first = args.named_child(0)?;
    let (program, argv, skip) = {
        let array = args.named_child(1)?;
        if array.kind() != "array" {
            return None;
        }
        (first, array, 0)
    };
    let mut input = false;
    let mut output = false;
    for option in children(args).skip(2) {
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
    match name {
        "child_process.spawn" | "child_process.execFile" => {
            subprocess(text, n.child_by_field_name("arguments")?)
        }
        _ => codegraph_bridge_ffi::collect::call(text, n),
    }
}
pub fn observe(text: &str, n: Node) -> Option<Role> {
    match n.kind() {
        "subscript" | "subscript_expression" => {
            let (base, pos) = raw(text, n).strip_suffix(']')?.rsplit_once('[')?;
            let slot = pos.parse::<usize>().ok()?.checked_sub(2)?;
            (base == "process.argv" && slot < 64).then_some(Arg(slot))
        }
        "call_expression" | "call" => call(text, n),
        _ => None,
    }
}
