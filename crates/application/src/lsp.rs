use super::*;
#[cfg(feature = "rust-lsp")]
use codegraph_rust_lsp::Initialization;

pub(crate) mod adapter;
pub use codegraph_lsp::{Failure, RpcError, Server};

pub fn profile(
    lang: &str,
    adapter: adapter::Adapter,
    package: Option<Box<dyn codegraph_lsp::Mapping>>,
) -> codegraph_lsp::Profile {
    let options = if crate::profiles::policy(lang).resources {
        json!({"handledSchemas":["file"],"provideFormatter":false})
    } else {
        #[cfg(feature = "rust-lsp")]
        {
            adapter.options()
        }
        #[cfg(not(feature = "rust-lsp"))]
        {
            let _ = adapter;
            Value::Null
        }
    };
    codegraph_lsp::Profile {
        #[cfg(not(feature = "python-lsp"))]
        setup: None,
        #[cfg(feature = "python-lsp")]
        setup: crate::profiles::policy(lang)
            .environment
            .then_some(codegraph_python_lsp::setup),
        options,
        #[cfg(feature = "rust-lsp")]
        wait: adapter.waits_for_status(),
        #[cfg(not(feature = "rust-lsp"))]
        wait: false,
        mapping: package,
        log: logging::rpc,
    }
}
