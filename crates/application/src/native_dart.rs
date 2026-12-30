//! Locate the same Dart SDK for analysis, snapshot identity and doctor.
use std::path::{Path, PathBuf};

fn sdk_at(path: &Path) -> Option<PathBuf> {
    let sdk = path.canonicalize().ok()?;
    sdk.join("lib/core/core.dart").is_file().then_some(sdk)
}

pub(super) fn sdk() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("DART_SDK") {
        let path = PathBuf::from(path);
        return path.is_absolute().then(|| sdk_at(&path))?;
    }
    if let Some(root) = std::env::var_os("FLUTTER_ROOT") {
        let root = PathBuf::from(root);
        if root.is_absolute() {
            return sdk_at(&root.join("bin/cache/dart-sdk"));
        }
    }
    // Resolve both a standalone SDK and Flutter's bin/dart wrapper without
    // executing a project-provided command during queries.
    for dir in std::env::split_paths(&std::env::var_os("PATH")?).filter(|p| p.is_absolute()) {
        if let Ok(binary) = dir.join("dart").canonicalize()
            && let Some(bin) = binary.parent()
            && let Some(root) = bin.parent()
            && let Some(sdk) = sdk_at(root).or_else(|| sdk_at(&bin.join("cache/dart-sdk")))
        {
            return Some(sdk);
        }
    }
    None
}

pub(super) const fn driver() -> super::Driver {
    super::Driver {
        members: None,
        lang: "dart",
        requirements: Some(|_, _, _| {
            vec![(
                "sdk",
                Some(sdk().is_some()),
                "Set DART_SDK to the SDK root or FLUTTER_ROOT to the Flutter installation.",
            )]
        }),
        version: "dart-graph-1",
        run: |root, bin, _, files, timeout, _, _| {
            let sdk = sdk().ok_or_else(|| anyhow::anyhow!("Dart SDK unavailable"))?;
            let sdk = sdk
                .to_str()
                .ok_or_else(|| anyhow::anyhow!("Invalid Dart SDK path"))?;
            codegraph_native_client::graph_files(
                bin,
                root,
                files,
                timeout,
                codegraph_semantic_layer::LIMIT,
                &[("DART_SDK", sdk.to_owned())],
            )
        },
    }
}
