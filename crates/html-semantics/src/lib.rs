use codegraph_core::graph::Module;
use codegraph_dom as dom;
use codegraph_parser::{emit, parse, raw, walk};
use std::path::Path;
use tree_sitter::Node;
pub type Styles = fn(&mut Module, &str, Node, (usize, usize));
pub fn collect(m: &mut Module, text: &str, root: Node, scripts: bool, styles: Option<Styles>) {
    let mut document = dom::Document::default();
    walk(root, |n| {
        if !document.active(n) {
            return;
        }
        if scripts
            && n.kind() == "raw_text"
            && n.parent().is_some_and(|p| p.kind() == "script_element")
        {
            dom::inline(m, text, n);
            return;
        }
        if let Some(css) = styles
            && n.kind() == "raw_text"
            && n.parent().is_some_and(|p| p.kind() == "style_element")
        {
            let body = raw(text, n);
            let (row, col) = codegraph_parser::coordinates(text, n);
            match parse(Path::new("inline.css"), body) {
                Ok(Some(tree)) => css(m, body, tree.root_node(), (row - 1, col - 1)),
                _ => m.flag(codegraph_core::graph::AnalysisIssue::Embedded),
            }
        }
        let begin = m.relations.len();
        if let Some(tag) = codegraph_html_syntax::tag(text, n, &mut m.relations) {
            document.element(m, text, n, begin, tag.inline);
            if let Some((kind, v)) = tag.href {
                emit(&mut m.relations, kind, raw(text, v), v, text, (0, 0));
            }
        }
    })
}
