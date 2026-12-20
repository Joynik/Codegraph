use super::*;
use codegraph_rust_lsp::Initialization;

pub(crate) mod adapter;
pub use codegraph_lsp::{Failure, RpcError, Server};

pub fn profile(
    lang: &str,
    adapter: adapter::Adapter,
    package: Option<swift::Package>,
) -> codegraph_lsp::Profile {
    let options = if crate::profiles::policy(lang).resources {
        json!({"handledSchemas":["file"],"provideFormatter":false})
    } else {
        adapter.options()
    };
    codegraph_lsp::Profile {
        options,
        wait: adapter.waits_for_status(),
        mapping: package.map(|p| Box::new(p) as Box<dyn codegraph_lsp::Mapping>),
        log: logging::rpc,
    }
}
