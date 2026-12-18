"""Explicit, offline CLI campaign. Run once per build and trial."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time

REV = "5d59fb134092b9d8c0622f146ddc183a19713932"
TASKS = {"P0": ["Workspace.save_projects", "pi_hooks_installed"],
         "P1": ["Workspace.hooks_path", "readHooks"]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("patchbay", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with args.output.open("x") as log:
        for task, names in TASKS.items():
            with tempfile.TemporaryDirectory() as temp:
                root = Path(temp) / "repo"
                root.mkdir()
                archive = Path(temp) / "source.tar"
                subprocess.run(["git", "archive", REV, "-o", archive],
                               cwd=args.patchbay, check=True)
                subprocess.run(["tar", "xf", archive], cwd=root, check=True)
                home = Path.home()
                env = dict(os.environ, HOME=temp, TMPDIR=temp, CARGO_NET_OFFLINE="true",
                           CODEGRAPH_SESSION=root.parent.name, CARGO_TARGET_DIR=temp + "/build")
                env.setdefault("RUSTUP_HOME", str(home / ".rustup"))
                env.setdefault("CARGO_HOME", str(home / ".cargo"))

                def run(mode, *cmd):
                    start = time.monotonic_ns()
                    proc = subprocess.run([binary, *cmd], env=env, cwd=root, text=True,
                                          capture_output=True, timeout=180)
                    elapsed = (time.monotonic_ns() - start) / 1e6
                    print(json.dumps(dict(binary=str(binary), task=task, mode=mode, ms=elapsed,
                                          status=proc.returncode, stdout=proc.stdout,
                                          stderr=proc.stderr)), file=log, flush=True)
                    proc.check_returncode()

                run("version", "-V")
                run("setup", "init", "--index-only")
                query = ["impact", *names, "--depth", "4", "--compact", "--max-tokens",
                         "2000", "--timings"]
                run("cold", *query, "--idle", "0")
                run("saved", *query, "--idle", "0")
                for tree in (root / ".codegraph/cache").glob("tree-*"):
                    tree.unlink()
                run("start", "start", "--idle", "30", "--timings",
                    *(["--lang", "rust"] if task == "P0" else []))
                run("warm", *query, "--idle", "30")


if __name__ == "__main__":
    main()
