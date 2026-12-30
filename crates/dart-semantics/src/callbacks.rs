//! Named closure parameters are keyed by the callable, not by argument order.
use super::*;
use inference::Ty;

pub(super) fn declared(
    text: &str,
    params: Node,
    aliases: &flow::CallbackAliases,
) -> BTreeMap<String, Vec<Ty>> {
    let mut result = BTreeMap::new();
    for p in children(params)
        .filter(|n| n.kind() == "optional_formal_parameters" && raw(text, *n).starts_with('{'))
        .flat_map(children)
        .filter(|n| n.kind() == "formal_parameter")
    {
        let Some(name) = field(text, p, "name") else {
            continue;
        };
        let Some(t) = children(p).find(|c| c.kind() == "type") else {
            continue;
        };
        if let Some(types) = flow::closure_types(text, t, aliases) {
            result.insert(name.strip_prefix('_').unwrap_or(name).into(), types);
        }
    }
    result
}

pub(super) fn primary(
    facts: &mut inference::Facts,
    index: usize,
    text: &str,
    params: Node,
    aliases: &flow::CallbackAliases,
) {
    let named = declared(text, params, aliases);
    if !named.is_empty() {
        facts.callback_labels.insert(index, named);
    }
}
