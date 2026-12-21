use super::*;

fn text<'a>(row: &'a Value, key: &str) -> &'a str {
    row[key].as_str().unwrap_or("unknown")
}

pub(super) fn render(args: &Args, rows: Vec<Value>, index: &Value, hints: &[String], global: bool) {
    let mut languages: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for row in rows {
        languages
            .entry(text(&row, "language").to_owned())
            .or_default()
            .push(row);
    }
    let mut details = index["skipped"].as_u64().unwrap_or_default() > 0;
    if languages.is_empty() || args.full {
        for hint in hints {
            println!("{hint}");
        }
    }
    for (lang, rows) in languages {
        let mut groups: Vec<(Value, Vec<Value>)> = Vec::new();
        let total = rows.len();
        for mut row in rows {
            let root = row["root"].take();
            if let Some((_, paths)) = groups.iter_mut().find(|(r, _)| *r == row) {
                paths.push(root);
            } else {
                groups.push((row, vec![root]));
            }
        }
        let mut summary = Vec::new();
        for (row, paths) in groups {
            let configured = text(&row, "configured");
            let effective = text(&row, "effective");
            let status = text(&row, "status");
            let mode = if configured == effective {
                configured.to_string()
            } else {
                format!("{configured} → {effective}")
            };
            let checks = row["checks"].as_array().unwrap();
            let issue = checks
                .iter()
                .find(|c| matches!(text(c, "status"), "failed" | "partial"))
                .or_else(|| {
                    checks
                        .iter()
                        .find(|c| text(c, "status") == "disabled" && status == "failed")
                });
            let reason = match issue.filter(|_| matches!(status, "failed" | "partial")) {
                Some(c) if text(c, "name") == "worker" => "worker missing".into(),
                Some(c) => format!("{} {}", text(c, "name"), text(c, "status")),
                None => status.to_owned(),
            };
            details |= issue.is_some() || status == "failed";
            let modes = if args.all {
                row["modes"]
                    .as_object()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| format!(" {k}={}", v.as_str().unwrap()))
                    .collect::<String>()
            } else {
                String::new()
            };
            if !args.full {
                let count = if paths.len() == total && total > 1 && status == "failed" {
                    format!(" ({total} workspaces)")
                } else if paths.len() == total {
                    String::new()
                } else {
                    format!(" ({}/{total})", paths.len())
                };
                let line = format!("{mode} · {reason}{count}{modes}");
                if !summary.contains(&line) {
                    summary.push(line);
                }
                continue;
            }
            let scope = if global {
                String::new()
            } else if paths.len() == 1 {
                format!(" [{}]", paths[0].as_str().unwrap().escape_default())
            } else {
                format!(" · {} workspaces", paths.len())
            };
            println!(
                "{lang}{scope}  configured={configured}  effective={effective}  backend={}  status={status}",
                text(&row, "backend")
            );
            if paths.len() != total && paths.len() > 1 {
                println!(
                    "  roots {}",
                    paths
                        .iter()
                        .map(|v| v.as_str().unwrap().escape_default().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                );
            }
            if !global {
                println!(
                    "  semantic {}",
                    index["languages"][&lang]["state"]
                        .as_str()
                        .unwrap_or("missing")
                );
            }
            if args.all {
                println!(" {modes}");
            }
            for c in checks {
                println!("  {}  {}", text(c, "name"), text(c, "status"));
                if let Some(h) = c["hint"].as_str() {
                    println!("    {h}");
                }
            }
        }
        if !args.full {
            if summary.len() > 2 {
                println!("{lang}  {total} workspaces · mixed results");
                details = true;
            } else {
                println!("{lang}  {}", summary.join(" | "));
            }
        }
    }
    if !args.full && details {
        println!("Details: --full");
    }
}
