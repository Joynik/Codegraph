"""Type-check the product with every nonempty subset of registered build features."""
from itertools import combinations
from pathlib import Path
import os
import subprocess
import tomllib


def main():
    root = Path(__file__).resolve().parents[1]
    languages = tomllib.loads((root / "Cargo.toml").read_text())["features"]["default"]
    env = dict(os.environ, CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0")
    for size in range(1, len(languages) + 1):
        for group in combinations(languages, size):
            features = ",".join(group)
            print(features, flush=True)
            subprocess.run(
                ["cargo", "check", "--quiet", "--locked", "--no-default-features",
                 "--features", features, "--bin", "codegraph", "-p", "codegraph"],
                cwd=root, env=env, check=True,
            )


if __name__ == "__main__":
    main()
