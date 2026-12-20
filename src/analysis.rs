//! Execution policy is separate from the syntax graph and server processes.
use crate::{Args, Mode, lsp::adapter::Adapter};
use serde::{Deserialize, Serialize};

#[derive(Default, Clone, Copy, Deserialize, Serialize, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Policy {
    #[default]
    #[serde(rename = "legacy")]
    Legacy,
    #[serde(alias = "off")]
    Syntax,
    #[serde(alias = "index")]
    Indexed,
    #[serde(alias = "auto", alias = "adaptive")]
    Dynamic,
}
pub(crate) type Policies = std::collections::BTreeMap<String, Policy>;
// Servers that scan the entire workspace per references request use definition
// probes at syntax call sites. Dynamic queries can still request full references.
pub(crate) const CALL_SITE_SERVERS: [&str; 1] = ["dart"];
// Prefer one lookup per occurrence to repeated project scans on large workspaces.
pub(crate) fn occurrence_kinds(lang: &str, files: usize) -> Option<&'static [&'static str]> {
    match lang {
        "rust" if files >= 256 => Some(&["identifier", "field_identifier"]),
        _ => None,
    }
}
pub(crate) const GENERIC_SERVERS: [&str; 3] = ["html", "css", "dart"];
pub(crate) const LANGUAGES: [&str; 7] = [
    "rust",
    "python",
    "typescript",
    "swift",
    "html",
    "css",
    "dart",
];

#[derive(Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub(crate) struct Language {
    #[serde(alias = "lsp")]
    pub mode: Option<Policy>,
    pub lsp_enabled: Option<bool>,
    pub dynamic_fallback: Option<bool>,
    pub servers: Option<Vec<Adapter>>,
    pub syntax: Option<Syntax>,
}
#[derive(Deserialize)]
pub(crate) enum Syntax {
    #[serde(rename = "tree-sitter")]
    TreeSitter,
}
pub(crate) fn parse(
    value: toml::Value,
) -> anyhow::Result<std::collections::BTreeMap<String, Language>> {
    let settings: std::collections::BTreeMap<String, Language> = value.try_into()?;
    for (lang, cfg) in &settings {
        anyhow::ensure!(
            LANGUAGES.contains(&lang.as_str()),
            "unsupported analysis language: {lang}"
        );
        anyhow::ensure!(
            cfg.mode != Some(Policy::Legacy),
            "analysis.{lang}.mode expects syntax, indexed or dynamic"
        );
        if let Some(ids) = &cfg.servers {
            anyhow::ensure!(
                lang == "rust" && ids.as_slice() == [Adapter::RustAnalyzer],
                "only analysis.rust.servers supports the rust-analyzer adapter"
            );
        }
    }
    Ok(settings)
}
impl Args {
    pub fn policy(&self, lang: &str) -> Policy {
        self.policies.get(lang).copied().unwrap_or_default()
    }
    // Preserve the pre-policy contract for inferred methods and --safe.
    pub fn destination(&self, call: &codegraph::graph::Call) -> Option<codegraph::graph::Id> {
        if call
            .legacy_receiver_language()
            .is_some_and(|lang| self.policy(lang) == Policy::Legacy)
            && !call.confirmed
        {
            None
        } else {
            call.to
        }
    }
    pub fn saved(&self, lang: &str) -> bool {
        !self.safe && !self.no_index && !self.syntax_only && self.policy(lang) != Policy::Syntax
    }
    pub fn live(&self, lang: &str) -> bool {
        !self.safe
            && !self.syntax_only
            && match self.policy(lang) {
                Policy::Syntax => false,
                Policy::Indexed => {
                    !self.no_index && matches!(self.mode, Mode::Index | Mode::Start | Mode::Init)
                }
                Policy::Legacy | Policy::Dynamic => true,
            }
    }
    pub fn needs_snapshot(&self) -> bool {
        !self.no_index
            && self.lang.as_deref().map_or_else(
                || !self.policies.is_empty(),
                |lang| self.policies.contains_key(lang),
            )
    }
}
