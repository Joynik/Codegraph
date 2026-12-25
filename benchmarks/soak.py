"""Opt-in macOS soak. Use a release binary and an explicit wall-clock budget."""

import argparse
import concurrent.futures
import csv
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path


def sample(key, writer, step):
    rows = subprocess.check_output(
        ["ps", "-axo", "pid=,ppid=,rss=,command="], text=True
    )
    processes = [line.split(None, 3) for line in rows.splitlines()]
    tracked = {pid for pid, _, _, cmd in processes if key in cmd}
    for _ in range(5):
        tracked.update(pid for pid, parent, _, _ in processes if parent in tracked)
    for pid, parent, rss, command in processes:
        if pid in tracked:
            role = (
                "watcher"
                if "--project-worker" in command
                else "worker"
                if "--session-worker" in command
                else Path(command.split()[0]).name
            )
            writer.writerow([step, pid, parent, rss, role])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("--seconds", type=int, required=True)
    parser.add_argument("--clients", type=int, choices=[1, 2, 4, 8], default=1)
    parser.add_argument("--functions", type=int, default=1000)
    parser.add_argument(
        "--watch", action="store_true", help="Keep a syntax watcher alive during edits"
    )
    args = parser.parse_args()
    binary = args.binary.resolve(strict=True)
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp) / "project"
        root.mkdir()
        # A unique binary path distinguishes this run from user sessions in ps.
        import shutil

        exe = Path(temp) / "codegraph"
        shutil.copy2(binary, exe)
        env = dict(
            os.environ, HOME=temp, TMPDIR=temp, CODEGRAPH_SESSION=root.parent.name
        )
        for i in range(0, args.functions, 1000):
            (root / f"part{i}.py").write_text(
                "".join(
                    f"def example{j}(): return {j}\n"
                    for j in range(i, min(i + 1000, args.functions))
                )
            )

        def query(_):
            result = subprocess.run(
                [exe, "callers", "main.py:1:5", "--idle", "5", "--timings"],
                cwd=root,
                env=env,
                capture_output=True,
                text=True,
                timeout=90,
                check=True,
            )
            if expected not in result.stdout:
                raise RuntimeError("stale or missing caller")
            return "graph_cache=reused" in result.stderr

        writer = csv.writer(sys.stdout)
        writer.writerow(["queries", "pid", "parent", "rss_kib", "role"])

        def control(*args):
            return subprocess.check_output([exe, *args], cwd=root, env=env, timeout=90)

        if args.watch:
            control("init", "--index-only", "--no-skill")
            control("start", "--lang", "python", "--idle", str(args.seconds + 90))
            pid = json.loads(control("status", "--json"))["pid"]
            sample(temp, writer, "before_edits")
        try:
            start = time.monotonic()
            count = 0
            reused = 0
            with concurrent.futures.ThreadPoolExecutor(args.clients) as pool:
                while time.monotonic() - start < args.seconds:
                    expected = f"caller_{count}_end"
                    (root / "main.py").write_text(
                        f"def leaf(): pass\ndef {expected}(): leaf()\n"
                    )
                    reused += sum(pool.map(query, range(10)))
                    count += 10
                    sample(temp, writer, count)
                    if args.watch:
                        status = json.loads(control("status", "--json"))
                        if (
                            not pid
                            or status["pid"] != pid
                            or not status["watch"]
                            or status["partial"]
                        ):
                            raise RuntimeError(status)
        finally:
            if args.watch:
                control("stop", "--all")
        print(f"queries={count} graph_cache_hits={reused}", file=sys.stderr)
        time.sleep(6)
        sample(temp, writer, "after_idle")
        if args.watch:
            remaining = subprocess.run(
                ["ps", "-p", str(pid), "-o", "command="], text=True, capture_output=True
            ).stdout
            if str(exe) in remaining:
                raise RuntimeError("watcher survived stop --all")


if __name__ == "__main__":
    main()
