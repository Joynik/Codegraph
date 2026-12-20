use super::*;
use codegraph_rust_lsp::Initialization;

pub(crate) mod adapter;
pub use codegraph_lsp::{Failure, RpcError, Server};

impl codegraph_lsp::Mapping for swift::Package {
    fn root(&self) -> &Path {
        &self.dir
    }
    fn outgoing(&self, message: &mut Value) {
        self.outgoing(message)
    }
    fn incoming(&self, message: &mut Value) {
        self.incoming(message)
    }
}
pub fn profile(
    lang: &str,
    adapter: adapter::Adapter,
    package: Option<swift::Package>,
) -> codegraph_lsp::Profile {
    let options = if codegraph_server_policy::policy(lang).resources {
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
