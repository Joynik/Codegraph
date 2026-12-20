//! Inspect configuration, executables and index metadata without launching servers.
use super::*;
pub fn run(base: &Path, args: &Args) -> Result<bool> {
    ensure!(args.targets.is_empty(), "doctor takes no targets");
    let config = Config::load(base, args.config.as_deref())?;
    let options = settings::options(base, args.config.as_deref())?;
    let index = if base.join(".codegraph/cache").is_dir() || !base.join(".codegraph").exists() {
        query::semantic::summary(base, args)?
    } else {
        json!({"index":"missing","languages":{}})
    };
    let mut servers = serde_json::Map::new();
    let mut healthy = true;
    let mut hints = Vec::new();
    match workspace::for_start(base, args) {
        Ok(roots) => {
            for (root, lang) in roots {
                if crate::native::requested(&options, &lang) {
                    let available = crate::native::binary(&lang).is_some();
                    if !available {
                        healthy = false;
                        hints.push(format!("Install codegraph-native-{lang} or select syntax."));
                    }
                    servers.insert(lang, json!(if available { "native" } else { "missing" }));
                    continue;
                }
                if !args.saved(&lang) {
                    servers.insert(lang, json!("disabled"));
                    continue;
                }
                let found = config.identity(&lang, &root).is_some();
                if !found || !servers.contains_key(&lang) {
                    servers.insert(lang.clone(), json!(if found { "found" } else { "missing" }));
                }
                if !found {
                    healthy = false;
                    hints.push(format!(
                        "Check the {lang} server command and PATH for {}.",
                        root.display()
                    ));
                }
                if index["index"] == "current" && index["languages"][&lang]["state"] != "current" {
                    hints.push(format!(
                        "Refresh {lang} with codegraph index --lang {lang}."
                    ));
                }
            }
        }
        Err(e) => {
            healthy = false;
            hints.push(e.to_string());
        }
    }
    hints.dedup();
    if index["index"] != "current" {
        hints.push("Run codegraph index to build or refresh the graph.".into());
    }
    if index["skipped"].as_u64().unwrap_or(0) > 0 {
        hints.push("Review skipped files with codegraph index --status.".into());
    }
    let info = json!({
        "version": codegraph_cli::VERSION,
        "configuration": "valid",
        "servers": servers,
        "index": index["index"],
        "coverage": index["languages"],
        "skipped": index["skipped"],
        "logging": options.logging,
        "journal": options.journal,
        "hints": hints
    });
    if args.json {
        println!("{info}");
    } else {
        println!(
            "Codegraph {}  config=valid  index={}  logging={}  journal={}",
            codegraph_cli::VERSION,
            index["index"].as_str().unwrap_or("unknown"),
            options.logging,
            options.journal
        );
        for (lang, server) in servers {
            println!(
                "{lang}  executable={}  semantic={}",
                server.as_str().unwrap_or("unknown"),
                index["languages"][&lang]["state"]
                    .as_str()
                    .unwrap_or("missing")
            );
        }
        for hint in hints {
            println!("{hint}");
        }
    }
    Ok(healthy)
}
