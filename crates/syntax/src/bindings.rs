use super::ancestors;
use codegraph_api::Receiver;
use std::collections::HashMap;
use tree_sitter::Node; // A conditional import is usable only inside its own block after the
// import statement. Competing bindings remain unresolved.
#[derive(Default)]
pub struct LocalImports {
    pub bindings: HashMap<usize, HashMap<String, LocalImport>>,
    pub declarations: HashMap<usize, HashMap<String, String>>,
    pub parent_globs: std::collections::HashSet<usize>,
}
pub struct LocalImport {
    pub block: Option<usize>,
    pub end: usize,
    pub receiver: Receiver,
    pub replaced: Option<(usize, Receiver)>,
}
impl LocalImports {
    pub fn lookup(&self, call: Node, name: &str) -> Option<Receiver> {
        if self.bindings.is_empty() {
            return None;
        }
        ancestors(call)
            .take_while(|n| n.kind() != "mod_item")
            .find_map(|n| {
                let binding = self.bindings.get(&n.id())?.get(name)?;
                Some(
                    if let Some((end, receiver)) = &binding.replaced
                        && *end <= call.start_byte()
                    {
                        receiver.clone()
                    } else if binding.end <= call.start_byte()
                        && binding
                            .block
                            .is_none_or(|b| ancestors(call).any(|a| a.id() == b))
                    {
                        binding.receiver.clone()
                    } else {
                        Receiver::Unknown
                    },
                )
            })
    }
}
