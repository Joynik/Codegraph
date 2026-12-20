//! Server execution policy. No process or workspace ownership.
#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub default_command: &'static [&'static str],
    pub startup_file: Option<&'static str>,
    pub session_env: &'static [&'static str],
    pub offline: bool,
    pub shared_owner: bool,
    pub workspace_members:
        Option<fn(&std::path::Path) -> Option<std::collections::HashSet<std::path::PathBuf>>>,
    pub environment: bool,
    pub poll_ms: Option<u64>,
    pub dependency_key: Option<fn(&std::path::Path, &[std::path::PathBuf]) -> u64>,
    pub call_sites: bool,
    pub synchronize: Option<fn(&mut codegraph_lsp::Server) -> anyhow::Result<()>>,
    pub document_id: Option<fn(&std::path::Path) -> Option<&'static str>>,
    pub probe_resolved: bool,
    pub supplement_aliases: bool,
    pub rebase: bool,
    pub synthetic_tests: bool,
    pub resources: bool,
    pub native: bool,
    pub occurrences: Option<(usize, &'static [&'static str])>,
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

impl Policy {
    pub fn sync(&self, server: &mut codegraph_lsp::Server) -> anyhow::Result<()> {
        if let Some(sync) = self.synchronize {
            sync(server)?;
        }
        Ok(())
    }
}
