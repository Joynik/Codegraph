use std::collections::HashMap;
mod selector;
pub use selector::Selector;

// Build sibling positions once per document. Appended nodes only update
// the previous last child and previous last sibling with the same tag.
pub use codegraph_model::dom::{Element, Order};
#[derive(Default)]
pub struct Siblings {
    last: HashMap<Option<usize>, usize>,
    same: HashMap<(Option<usize>, Box<str>), usize>,
}
impl Siblings {
    pub fn index(nodes: &mut [Element]) -> Self {
        let mut table = Self::default();
        for i in 0..nodes.len() {
            table.add(nodes, i);
        }
        table
    }
    pub fn add(&mut self, nodes: &mut [Element], i: usize) {
        let parent = nodes[i].parent;
        let previous = self.last.insert(parent, i);
        let same = self.same.insert((parent, nodes[i].tag.clone()), i);
        let mut order = Order {
            previous,
            ..Default::default()
        };
        if let Some(k) = previous {
            nodes[k].order.has_next = true;
            order.before = nodes[k].order.before + 1;
        }
        if let Some(k) = same {
            nodes[k].order.same_next = true;
            order.same_before = nodes[k].order.same_before + 1;
        }
        nodes[i].order = order;
    }
}
