pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        resources: true,
        ..Default::default()
    }
}

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
