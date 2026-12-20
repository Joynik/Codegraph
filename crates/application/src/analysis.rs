//! Execution policy is separate from the syntax graph and server processes.
use crate::lsp::adapter::Adapter;
use serde::Deserialize;

pub(crate) use codegraph_api::Policy;
pub(crate) type Policies = std::collections::BTreeMap<String, Policy>;
pub(crate) use crate::profiles::occurrence_kinds;
pub(crate) use codegraph_languages::LANGUAGES;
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
            codegraph_languages::KNOWN.contains(&lang.as_str()),
            "unsupported analysis language: {lang}"
        );
        anyhow::ensure!(
            cfg.mode != Some(Policy::Legacy),
            "analysis.{lang}.mode expects syntax, indexed or dynamic"
        );
        if let Some(ids) = &cfg.servers {
            anyhow::ensure!(
                codegraph_languages::provider(lang)
                    .and_then(|p| p.adapter)
                    .is_some_and(|id| ids.as_slice() == [Adapter::named(id)])
                    || (codegraph_languages::provider(lang).is_none()
                        && codegraph_languages::KNOWN.contains(&lang.as_str())),
                "only analysis.rust.servers supports the rust-analyzer adapter"
            );
        }
    }
    Ok(settings)
}
