// The catalog macro resolves these crates at its invocation site.
#[cfg(feature = "dart")]
use ::codegraph_dart_semantics;

use super::*;
use codegraph_core::graph::Graph;
use codegraph_frontend::{Analyzer, Observers, Sites};
use inference::Rules;
macro_rules! analyzers {
    ($(($feature:literal, $module:ident, $server_feature:literal, $server:ident $(, $analysis:ident)?)),+) => {
        static PROVIDERS: &[&dyn Analyzer] = &[
            #[cfg(any(feature="typescript", feature="html", feature="css"))]
            &resources::Provider,
            $($(#[cfg(feature=$feature)] &$analysis::Provider,)?)*
        ];
    };
}
codegraph_languages::catalog!(analyzers);
fn provider(path: &Path) -> Option<&'static dyn Analyzer> {
    by_language(language(path)?)
}
pub(super) fn by_language(lang: &str) -> Option<&'static dyn Analyzer> {
    PROVIDERS
        .iter()
        .copied()
        .find(|p| p.languages().contains(&lang))
}
pub(super) fn collect(
    module: Module,
    text: &str,
    tree: tree_sitter::Node,
    sites: &Sites,
) -> Module {
    let Some(p) = provider(&module.path) else {
        return module;
    };
    p.collect(
        module,
        text,
        tree,
        sites,
        Observers {
            interop: interop::observe,
            #[cfg(not(feature = "typescript"))]
            script: |_, _, _, _| {},
            #[cfg(feature = "typescript")]
            script: |m, t, n, _| resources::dom::script::observe(m, t, n, (0, 0)),
        },
    )
}
/// Build producers run before resolution. Consumers see only the final graph.
#[derive(Default)]
pub struct BridgeState {
    artifacts: Vec<interop::Artifact>,
}
struct Pass {
    id: &'static str,
    run: fn(&mut Graph, &Paths, &mut BridgeState),
}
const PREPARE: &[Pass] = &[Pass {
    id: "build",
    run: |graph, paths, state| {
        let (units, artifacts) = compilation::link(graph, paths);
        graph.targets.units = units;
        state.artifacts = artifacts;
    },
}];
const FINISH: &[Pass] = &[Pass {
    id: "ffi",
    run: |g, p, s| interop::link(g, p, &s.artifacts),
}];
fn execute(passes: &[Pass], g: &mut Graph, p: &Paths, state: &mut BridgeState) {
    for pass in passes {
        debug_assert!(!pass.id.is_empty());
        (pass.run)(g, p, state);
    }
}
#[test]
fn unique_bridge_passes() {
    let mut names = std::collections::HashSet::new();
    for pass in PREPARE.iter().chain(FINISH) {
        assert!(names.insert(pass.id));
    }
}
pub struct Registry;
impl Pipeline for Registry {
    type Artifacts = BridgeState;
    fn prepare(graph: &mut Graph, paths: &Paths) -> Self::Artifacts {
        for m in &mut graph.files {
            m.links_incomplete = m.endpoints.len() > interop::LIMIT;
        }
        for p in PROVIDERS {
            p.prepare(graph, paths);
        }
        let mut state = BridgeState::default();
        execute(PREPARE, graph, paths, &mut state);
        state
    }
    fn finish(graph: &mut Graph, paths: &Paths, mut state: Self::Artifacts) {
        execute(FINISH, graph, paths, &mut state);
    }
    fn resolve(graph: &Graph, from: Id, call: &Call, names: &Names, paths: &Paths) -> Option<Id> {
        provider(&graph.files[from.0].path)?.resolve(graph, from, call, names, paths)
    }
    fn invoked(graph: &Graph, file: usize, outer: &Call, paths: &Paths) -> Option<bool> {
        provider(&graph.files[file].path)?.invoked(graph, file, outer, paths)
    }
    fn rules<'a>(
        graph: &'a Graph,
        path: &Path,
        paths: &'a Paths,
        names: &'a Names,
    ) -> Option<Box<dyn Rules + 'a>> {
        provider(path)?.rules(graph, paths, names)
    }
}

#[test]
fn enabled_grammars_have_exactly_one_analyzer() {
    for lang in codegraph_languages::LANGUAGES {
        assert_eq!(
            PROVIDERS
                .iter()
                .filter(|p| p.languages().contains(&lang))
                .count(),
            1,
            "{lang}"
        );
    }
    for p in PROVIDERS {
        for lang in p.languages() {
            assert!(codegraph_languages::LANGUAGES.contains(lang), "{lang}");
        }
    }
}

pub(crate) fn versions() -> Vec<(&'static str, &'static str)> {
    let mut result = vec![
        ("analysis", env!("CARGO_PKG_VERSION")),
        ("core", codegraph_core::VERSION),
        ("parser", codegraph_parser::VERSION),
        ("build-rules", compilation::RULE_VERSION),
    ];
    result.extend(
        codegraph_languages::PROVIDERS
            .iter()
            .map(|p| (p.name, p.version)),
    );
    for p in PROVIDERS {
        result.push((p.identity(), p.version()));
    }
    const PACKAGES: &[(&str, &str)] = include!(concat!(env!("OUT_DIR"), "/versions.rs"));
    result.extend_from_slice(PACKAGES);
    result.sort_unstable();
    result.dedup();
    result
}
