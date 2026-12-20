pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        resources: true,
        ..Default::default()
    }
}
