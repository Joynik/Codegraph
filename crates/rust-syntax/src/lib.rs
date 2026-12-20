//! Lower Rust expressions into shared type facts.
use codegraph_syntax::{
    BlockBindings, ancestors, block_bindings, coordinates, field, parameter_binds, raw,
};
use std::collections::{BTreeMap, HashMap};
use tree_sitter::Node;
pub mod conditions;
pub mod infer;
pub mod macros;
use codegraph_api::{Receiver, single};

mod tests_scope;
pub use tests_scope::rust_test_item;
