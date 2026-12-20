//! Server execution policy. No process or workspace ownership.
#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub shared_owner: bool,
    pub workspace_members: bool,
    pub environment: bool,
    pub call_sites: bool,
    pub rebase: bool,
    pub synthetic_tests: bool,
    pub resources: bool,
    pub native: bool,
    pub occurrences: Option<(usize, &'static [&'static str])>,
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
