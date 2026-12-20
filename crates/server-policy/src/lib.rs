//! Server execution policy. No process or workspace ownership.
#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub default_command: &'static [&'static str],
    pub startup_file: Option<&'static str>,
    pub session_env: &'static [&'static str],
    pub offline: bool,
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
