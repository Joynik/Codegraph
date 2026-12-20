"""Type-check the product with every nonempty subset of registered build features."""
from itertools import combinations
from pathlib import Path
import os
import subprocess
import tomllib


def verify_packages(root, env, languages, group):
    """Check actual Cargo resolution, including transitively enabled features."""
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "-p", "codegraph", "--no-default-features",
         "--features", ",".join(group), "--edges", "normal", "--prefix", "none"],
        cwd=root, env=env, text=True,
    )
    packages = {line.split()[0] for line in tree.splitlines() if line.startswith("codegraph-")}
    for lang in languages:
        for suffix in ("", "-syntax", "-semantics", "-lsp", "-project", "-native-adapter"):
            name = lang + suffix
            if not (root / "crates" / name / "Cargo.toml").exists():
                continue
            if (f"codegraph-{name}" in packages) != (lang in group):
                raise RuntimeError(f"{name} violates language selection for {group}")


def main():
    root = Path(__file__).resolve().parents[1]
    languages = tomllib.loads((root / "Cargo.toml").read_text())["features"]["default"]
    env = dict(os.environ, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0")
    for size in range(1, len(languages) + 1):
        for group in combinations(languages, size):
            features = ",".join(group)
            print(features, flush=True)
            verify_packages(root, env, languages, group)
            subprocess.run(
                ["cargo", "check", "--quiet", "--locked", "--no-default-features",
                 "--features", features, "--bin", "codegraph", "-p", "codegraph"],
                cwd=root, env=env, check=True,
            )


if __name__ == "__main__":
    main()
