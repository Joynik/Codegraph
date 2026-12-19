//! Execution policy is separate from the syntax graph and server processes.
use crate::{Args, Mode, lsp::adapter::Adapter};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Policy {
    #[default]
    #[serde(rename = "legacy")]
    Legacy,
    Off,
    Index,
    Auto,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Analysis {
    pub rust: Rust,
}
#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Rust {
    pub lsp: Option<Policy>,
    pub servers: Option<Vec<Adapter>>,
    pub syntax: Option<Syntax>,
}
#[derive(Deserialize)]
pub(crate) enum Syntax {
    #[serde(rename = "tree-sitter")]
    TreeSitter,
}
impl Analysis {
    pub fn parse(value: toml::Value) -> anyhow::Result<Self> {
        let settings: Self = value.try_into()?;
        anyhow::ensure!(
            settings.rust.lsp != Some(Policy::Legacy),
            "analysis.rust.lsp expects off, index or auto"
        );
        if let Some(ids) = &settings.rust.servers {
            anyhow::ensure!(
                ids.as_slice() == [Adapter::RustAnalyzer],
                "analysis.rust.servers expects one rust-analyzer adapter"
            );
        }
        Ok(settings)
    }
}
impl Args {
    // Preserve the pre-policy contract for inferred methods and --safe.
    pub fn destination(&self, call: &codegraph::graph::Call) -> Option<codegraph::graph::Id> {
        if self.rust_policy == Policy::Legacy && call.typed_receiver() && !call.confirmed {
            None
        } else {
            call.to
        }
    }
    pub fn saved(&self, lang: &str) -> bool {
        !self.safe
            && !self.no_index
            && !self.syntax_only
            && (lang != "rust" || self.rust_policy != Policy::Off)
    }
    pub fn live(&self, lang: &str) -> bool {
        !self.safe
            && !self.syntax_only
            && (lang != "rust"
                || match self.rust_policy {
                    Policy::Off => false,
                    Policy::Index => {
                        !self.no_index
                            && matches!(self.mode, Mode::Index | Mode::Start | Mode::Init)
                    }
                    _ => true,
                })
    }
    pub fn rust_snapshot(&self) -> bool {
        !self.no_index
            && self.rust_policy != Policy::Legacy
            && self.lang.as_deref().is_none_or(|l| l == "rust")
    }
}
