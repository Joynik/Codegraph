//! Shared bookkeeping for source-ordered syntax visitors.
use codegraph_api::Receiver;
use codegraph_core::graph::{Call, Function, Module};
use codegraph_syntax::{ancestors, coordinates, raw};
use std::collections::{BTreeSet, HashMap};
use tree_sitter::Node;
pub type Sites = BTreeSet<(usize, usize)>;
pub type Observer = fn(&mut Module, &str, Node, &str);
#[derive(Default)]
pub struct Scan {
    pub scopes: HashMap<usize, usize>,
    handled: BTreeSet<usize>,
    indirect: BTreeSet<String>,
}
impl Scan {
    pub fn parent(&self, n: Node) -> Option<usize> {
        ancestors(n).find_map(|a| self.scopes.get(&a.id()).copied())
    }
    pub fn define(&mut self, module: &mut Module, scope: Node, id: Node, function: Function) {
        self.scopes.insert(scope.id(), module.functions.len());
        self.handled.insert(id.id());
        module.functions.push(function);
    }
    pub fn call(&mut self, module: &mut Module, from: usize, id: Node, call: Call) {
        if !call.callback {
            self.handled.insert(id.id());
        }
        module.functions[from].calls.push(call);
    }
    pub fn track(&mut self, text: &str, n: Node, registrations: &Sites) {
        if matches!(
            n.kind(),
            "identifier" | "field_identifier" | "property_identifier"
        ) && !self.handled.contains(&n.id())
            && (registrations.is_empty() || !registrations.contains(&coordinates(text, n)))
        {
            self.indirect.insert(raw(text, n).to_string());
        }
    }
    pub fn finish(self, module: &mut Module) {
        module.indirect = self.indirect.into_iter().collect();
    }
}
pub fn function(
    text: &str,
    id: Node,
    n: Node,
    owner: String,
    parent: Option<usize>,
    test: bool,
) -> Function {
    let (line, col) = coordinates(text, id);
    Function {
        name: raw(text, id).into(),
        owner,
        line,
        col,
        end: n.end_position().row + 1,
        test,
        parent,
        flow: vec![],
        invokes_first: false,
        calls: vec![],
    }
}
pub fn call(text: &str, id: Node, receiver: Receiver, callback: bool) -> Call {
    let (line, col) = coordinates(text, id);
    Call {
        confirmed: false,
        displaced: None,
        via: None,
        immediate: false,
        file_mode: None,
        context_manager: false,
        operation: None,
        effect: None,
        name: raw(text, id).into(),
        line,
        col,
        render: false,
        callback,
        lambda_body: false,
        receiver,
        to: None,
    }
}
pub fn unwrap(mut fun: Node) -> Option<Node> {
    while matches!(
        fun.kind(),
        "await_expression" | "parenthesized_expression" | "generic_function"
    ) {
        fun = fun.named_child(0)?
    }
    Some(fun)
}
