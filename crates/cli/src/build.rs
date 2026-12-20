fn main() {
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    let manifest: toml::Table = include_str!("../../../Cargo.toml")
        .parse()
        .expect("root manifest");
    println!(
        "cargo:rustc-env=CODEGRAPH_PRODUCT_VERSION={}",
        manifest["package"]["version"]
            .as_str()
            .expect("product version")
    );
}
