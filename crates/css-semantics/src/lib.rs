use codegraph_core::graph::Module;
use codegraph_dom as dom;
use codegraph_syntax::walk;
use tree_sitter::Node;
pub fn css(m: &mut Module, text: &str, root: Node, origin: (usize, usize)) {
    walk(root, |n| {
        dom::rule(m, text, n, origin);
        codegraph_css_syntax::observe(&mut m.relations, text, n, origin);
    })
}
