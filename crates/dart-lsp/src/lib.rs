pub fn policy() -> codegraph_server_policy::Policy {
    codegraph_server_policy::Policy {
        call_sites: true,
        ..Default::default()
    }
}
