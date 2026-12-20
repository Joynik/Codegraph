//! Composition of project policies, language semantics and graph passes.
pub use codegraph_project::{
    Exclusions, discovery, global_settings, is_test_file, language, skip, source, visit,
    visit_with_apps,
};
pub mod graph;
pub use bridges as tauri;
pub use codegraph_bridge_tauri as bridges;
pub use codegraph_syntax as syntax;
pub use syntax::{RustTestScopes, evidence, parse as parse_source};
