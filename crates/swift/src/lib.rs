pub use tree_sitter_swift::LANGUAGE;
#[derive(Default)]
pub struct Target<'a> {
    pub name: &'a str,
    pub kind: &'a str,
    pub module: &'a str,
    pub dependencies: Vec<&'a str>,
    pub paths: Vec<&'a str>,
}

// Accept only simple XcodeGen block mappings and literal paths. Never
// interpolate arbitrary project settings into the executable manifest.
pub fn xcodegen(text: &str) -> Vec<Target<'_>> {
    let mut result: Vec<Target> = Vec::new();
    let mut dependencies = false;
    let mut sources = false;
    for line in text
        .lines()
        .skip_while(|l| l.trim_end() != "targets:")
        .skip(1)
    {
        let row = line.split('#').next().unwrap_or("").trim_end();
        if row.is_empty() {
            continue;
        }
        let trimmed = row.trim_start();
        let indent = row.len() - trimmed.len();
        if indent == 0 {
            break;
        }
        if indent == 2 {
            result.push(Target {
                name: trimmed.strip_suffix(':').unwrap_or(""),
                ..Default::default()
            });
            sources = false;
            continue;
        }
        let Some(t) = result.last_mut() else { continue };
        if indent == 4 {
            dependencies = trimmed == "dependencies:";
            sources = trimmed == "sources:";
        }
        fn value(v: &str) -> &str {
            v.trim().trim_matches(['"', '\''])
        }
        if let Some(v) = trimmed.strip_prefix("type:").filter(|_| indent == 4) {
            t.kind = value(v);
        }
        if let Some(v) = trimmed.strip_prefix("PRODUCT_MODULE_NAME:") {
            t.module = value(v);
        }
        if dependencies
            && indent == 6
            && let Some(dep) = trimmed.strip_prefix("- target:")
        {
            t.dependencies.push(value(dep));
        }
        if sources
            && indent == 6
            && let Some(v) = trimmed.strip_prefix("- ")
        {
            t.paths.push(value(v.strip_prefix("path:").unwrap_or(v)));
        }
    }
    result
}

pub const PROVIDER: codegraph_api::Provider<tree_sitter::Language> = codegraph_api::Provider {
    name: "swift",
    version: env!("CARGO_PKG_VERSION"),
    extensions: &["swift"],
    markers: &["Package.swift", "project.yml"],
    dependencies: &[
        "Package.swift",
        "Package.resolved",
        "project.yml",
        "buildServer.json",
    ],
    grammar: |_| LANGUAGE.into(),
};
