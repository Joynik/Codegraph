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
        if !self.handled.contains(&n.id())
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
pub fn unwrap(mut fun: Node, wrapped: impl Fn(&str) -> bool) -> Option<Node> {
    while wrapped(fun.kind()) {
        fun = fun.named_child(0)?
    }
    Some(fun)
}

pub type Import = (String, (String, String));
pub fn record(
    m: &mut Module,
    text: &str,
    n: Node,
    declaration: Option<(&str, Node)>,
    imported: Option<Import>,
    type_owner: Option<&str>,
) {
    use codegraph_api::Relation;

    let mut add = |kind: &str, symbol: &str, detail: &str, at: Node| {
        let (line, column) = coordinates(text, at);
        m.relations.push(Relation {
            kind: kind.into(),
            symbol: symbol.into(),
            detail: detail.into(),
            line,
            column,
        });
    };

    if let Some((name, (src, original))) = imported {
        add("import", &name, &format!("{original} from {src}"), n);
    }
    if let Some((kind, id)) = declaration {
        add(kind, raw(text, id), "", id);
    }
    if let Some(owner) = type_owner {
        add("uses-type", owner, raw(text, n), n);
    }
}

use codegraph_core::graph::{Graph, Id, Names, Paths, inference::Rules};
/// Assembly supplies bridge observers. Providers never load each other.
#[derive(Clone, Copy)]
pub struct Observers {
    pub interop: Observer,
    pub script: Observer,
}
pub type FlowReporter = fn(
    &Graph,
    bool,
    u64,
    &mut dyn FnMut(&str, &str, String, String),
    Vec<(Id, u64)>,
    &std::collections::HashSet<Id>,
);
pub trait Analyzer: Sync {
    fn supplement(&self, _module: &mut Module, _text: &str, _tree: Node, _observe: Observer) {}
    fn contract(&self, _g: &Graph, _target: &str) -> Option<(std::path::PathBuf, usize, usize)> {
        None
    }
    fn dispatch_kind(&self, _kind: &str) -> Option<bool> {
        None
    }
    fn ambiguous(
        &self,
        _g: &Graph,
        _base: &std::path::Path,
        _root: &std::path::Path,
        _tests: bool,
        _matches: &dyn Fn(&std::path::Path, &Function) -> bool,
    ) -> bool {
        false
    }
    fn flow(&self) -> Option<FlowReporter> {
        None
    }

    fn identity(&self) -> &'static str;
    fn version(&self) -> &'static str;
    fn languages(&self) -> &'static [&'static str];
    fn collect(
        &self,
        module: Module,
        text: &str,
        tree: Node,
        sites: &Sites,
        hooks: Observers,
    ) -> Module;
    fn prepare(&self, _graph: &mut Graph, _paths: &Paths) {}
    fn invoked(&self, _graph: &Graph, _file: usize, _outer: &Call, _paths: &Paths) -> Option<bool> {
        None
    }
    fn resolve(
        &self,
        _graph: &Graph,
        _from: Id,
        _call: &Call,
        _names: &Names,
        _paths: &Paths,
    ) -> Option<Id> {
        None
    }
    fn rules<'a>(
        &self,
        _graph: &'a Graph,
        _paths: &'a Paths,
        _names: &'a Names,
    ) -> Option<Box<dyn Rules + 'a>> {
        None
    }
}
