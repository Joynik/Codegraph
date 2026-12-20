//! Lower Rust expressions into shared type facts.
use codegraph_syntax::{BlockBindings, ancestors, coordinates, field, parameter_binds, raw};
use std::collections::{BTreeMap, HashMap};
use tree_sitter::Node;
pub mod conditions;
pub mod infer;
pub mod macros;
use codegraph_api::{Receiver, single};

pub mod related;
mod tests_scope;
pub use tests_scope::rust_test_item;

pub fn block_bindings<'a, 'tree>(
    scope: Node<'tree>,
    bindings: &'a mut BlockBindings<'tree>,
) -> &'a [Node<'tree>] {
    codegraph_syntax::block_bindings(scope, bindings, |v| v.kind() == "let_declaration")
}
