"""Explicit, offline CLI campaign. Run once per build and trial."""

import argparse
import json
import os
import subprocess
import tempfile
import time
from pathlib import Path


def snapshot(project, revision, root):
    commit = subprocess.check_output(
        ["git", "rev-parse", "--verify", "--end-of-options", revision + "^{commit}"],
        cwd=project,
        text=True,
    ).strip()
    archive = root.parent / "source.tar"
    subprocess.run(["git", "archive", commit, "-o", archive], cwd=project, check=True)
    subprocess.run(["tar", "-xf", archive], cwd=root, check=True)
    return commit


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("project", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("symbols", nargs="+")
    parser.add_argument("--revision", default="HEAD")
    parser.add_argument("--lang")
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with args.output.open("x") as log, tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / "repo"
        root.mkdir()
        commit = snapshot(args.project, args.revision, root)
        home = Path.home()
        env = dict(
            os.environ,
            HOME=temp,
            TMPDIR=temp,
            CARGO_NET_OFFLINE="true",
            CODEGRAPH_SESSION=root.parent.name,
            CARGO_TARGET_DIR=temp + "/build",
        )
        env.setdefault("RUSTUP_HOME", str(home / ".rustup"))
        env.setdefault("CARGO_HOME", str(home / ".cargo"))

        def run(mode, *cmd):
            start = time.monotonic_ns()
            proc = subprocess.run(
                [binary, *cmd],
                env=env,
                cwd=root,
                text=True,
                capture_output=True,
                check=False,
                timeout=180,
            )
            elapsed = (time.monotonic_ns() - start) / 1e6
            print(
                json.dumps(
                    {
                        "binary": str(binary),
                        "revision": commit,
                        "symbols": args.symbols,
                        "mode": mode,
                        "ms": elapsed,
                        "status": proc.returncode,
                        "stdout": proc.stdout,
                        "stderr": proc.stderr,
                    }
                ),
                file=log,
                flush=True,
            )
            proc.check_returncode()

        run("version", "-V")
        run("setup", "init", "--index-only", "--no-skill")
        query = [
            "impact",
            *args.symbols,
            "--depth",
            "4",
            "--compact",
            "--max-tokens",
            "2000",
            "--timings",
        ]
        run("cold", *query, "--idle", "0")
        run("saved", *query, "--idle", "0")
        for tree in (root / ".codegraph/cache").glob("tree-*"):
            tree.unlink()
        run(
            "start",
            "start",
            "--idle",
            "30",
            "--timings",
            *(["--lang", args.lang] if args.lang else []),
        )
        try:
            run("warm", *query, "--idle", "30")
        finally:
            run("stop", "stop", "--all")


if __name__ == "__main__":
    main()
