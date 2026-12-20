use super::*;
#[cfg(feature = "rust")]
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
        #[cfg(feature = "rust")]
        {
            adapter.options()
        }
        #[cfg(not(feature = "rust"))]
        {
            let _ = adapter;
            Value::Null
        }
    };
    codegraph_lsp::Profile {
        #[cfg(not(feature = "python"))]
        setup: None,
        #[cfg(feature = "python")]
        setup: crate::profiles::policy(lang)
            .environment
            .then_some(codegraph_python_lsp::setup),
        options,
        #[cfg(feature = "rust")]
        wait: adapter.waits_for_status(),
        #[cfg(not(feature = "rust"))]
        wait: false,
        mapping: package,
        log: logging::rpc,
    }
}
