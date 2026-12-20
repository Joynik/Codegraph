//! Server execution policy. No process or workspace ownership.
#[derive(Clone, Copy, Default)]
pub struct Policy {
    pub call_sites: bool,
    pub rebase: bool,
    pub synthetic_tests: bool,
    pub resources: bool,
    pub native: bool,
    pub occurrences: Option<(usize, &'static [&'static str])>,
}
pub fn policy(lang: &str) -> Policy {
    let mut p = Policy::default();
    match lang {
        "rust" => {
            p.native = true;
            p.occurrences = Some((256, &["identifier", "field_identifier"]));
        }
        "swift" => p.rebase = true,
        "typescript" => p.synthetic_tests = true,
        "html" | "css" => p.resources = true,
        "dart" => p.call_sites = true,
        _ => {}
    }
    p
}
pub fn occurrence_kinds(lang: &str, files: usize) -> Option<&'static [&'static str]> {
    let (min, kinds) = policy(lang).occurrences?;
    (files >= min).then_some(kinds)
}
pub const GENERIC_SERVERS: [&str; 3] = ["html", "css", "dart"];
