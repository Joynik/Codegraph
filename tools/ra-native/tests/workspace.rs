#![cfg(feature = "standalone")]
use std::{fs, process::Command};

#[test]
fn resolves_local_method_after_unicode() {
    let dir = std::env::temp_dir().join(format!("cg-native-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    fs::create_dir(dir.join("src")).unwrap();
    fs::write(
        dir.join("Cargo.toml"),
        "[package]\nname='native_fixture'\nversion='0.1.0'\nedition='2024'\n",
    )
    .unwrap();
    fs::write(
        dir.join("src/lib.rs"),
        "struct Item;\nimpl Item { fn read(&self) {} }\nfn run() { let é = Item; é.read(); }\nfn helper(){}\n#[cfg(test)] mod checks {\n fn helper(){}\n fn check(){helper();}\n}\n#[cfg(debug_assertions)] fn tick(){}\n#[cfg(not(debug_assertions))] fn tick(){}\nfn go(){tick();}\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_codegraph-ra"))
        .arg(&dir)
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .output()
        .unwrap();
    fs::remove_dir_all(&dir).unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let rows = std::str::from_utf8(&output.stdout).unwrap();
    assert!(
        rows.lines().any(
            |row| serde_json::from_str::<serde_json::Value>(row).unwrap()
                == serde_json::json!([["src/lib.rs", 7, 13], ["src/lib.rs", 6, 5], true])
        ),
        "{rows}"
    );
    assert!(
        rows.lines().any(
            |row| serde_json::from_str::<serde_json::Value>(row).unwrap()
                == serde_json::json!([["src/lib.rs", 11, 9], ["src/lib.rs", 9, 29], true])
        ),
        "{rows}"
    );
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .lines()
            .any(
                |row| serde_json::from_str::<serde_json::Value>(row).unwrap()
                    == serde_json::json!([["src/lib.rs", 3, 28], ["src/lib.rs", 2, 16], true])
            )
    );
}
