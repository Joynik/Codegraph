"""Compare NativeGraph workers sequentially on the same trusted project (macOS/Linux)."""

import argparse
import json
import os
import statistics
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from native_update import require


def graph(raw):
    files, definitions, partial = set(), set(), set()
    sites, pairs, direct, callbacks = set(), set(), set(), set()
    for ws in raw["workspaces"]:
        paths = ws["files"]
        files.update(paths)

        def point(p, paths=paths):
            i, line, col = p
            require(0 <= i < len(paths) and line > 0 and col > 0, "invalid point")
            return paths[i], line, col

        definitions.update(point(d["at"]) for d in ws["definitions"])
        part = ws.get("partial_files", [])
        partial.update(paths[i] for i in part)
        if ws.get("partial") and not part:
            partial.update(paths)
        conditional = set(map(point, ws.get("conditional", [])))
        candidates = set(map(point, ws.get("callbacks", [])))
        for a, b, c in ws["sites"]:
            caller, loc = point(a), point(b)
            target = point(c) if c is not None else None
            entry = caller, loc, target, loc in conditional, loc in candidates
            sites.add(entry)
            if loc in candidates:
                callbacks.add(entry)
            elif target is not None:
                pair = tuple(sorted((caller, target)))
                pairs.add(pair)
                if loc not in conditional:
                    direct.add(pair)
    require(files, "empty graph")
    require(
        all(
            a in definitions and (c is None or c in definitions)
            for a, _, c, _, _ in sites
        ),
        "unknown endpoint",
    )
    return {
        "files": files,
        "partial": partial,
        "definitions": definitions,
        "sites": sites,
        "pairs": pairs,
        "direct": direct,
        "callbacks": callbacks,
    }


def measure(binary, root, request, args):
    with tempfile.TemporaryFile() as src, tempfile.TemporaryFile() as out:
        src.write(request)
        src.seek(0)
        start = time.perf_counter()
        with subprocess.Popen(
            [binary.resolve(), "--graph", root, *args], stdin=src, stdout=out
        ) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            proc.returncode = os.waitstatus_to_exitcode(status)
            seconds = time.perf_counter() - start
            require(proc.returncode == 0, f"{binary.name} exited {proc.returncode}")
        out.seek(0)
        raw = json.load(out)
    return (
        (raw["language"], raw["version"]),
        graph(raw),
        {
            "seconds": seconds,
            "peak_mib": usage.ru_maxrss
            / (1024**2 if sys.platform == "darwin" else 1024),
        },
    )


def compare(old, new):
    return {
        k: {
            "before": len(v),
            "after": len(new[k]),
            "added": len(new[k] - v),
            "lost": len(v - new[k]),
        }
        for k, v in old.items()
    }


def main():
    p = argparse.ArgumentParser(description=__doc__)
    for name in ("before", "after", "root"):
        p.add_argument(name, type=Path)
    p.add_argument(
        "--input", type=Path, help="Worker stdin, e.g. a JSON array of relative paths"
    )
    p.add_argument("--workspace", action="append", default=[])
    p.add_argument("--repeat", type=int, default=3)
    p.add_argument(
        "--strict", action="store_true", help="Exit nonzero on any graph change"
    )
    a = p.parse_args()
    require(a.repeat > 0, "positive repeat required")
    request = a.input.read_bytes() if a.input else b""
    results = {}
    samples = {"before": [], "after": []}
    for i in range(a.repeat):
        for name in ("before", "after") if i % 2 == 0 else ("after", "before"):
            ident, data, metrics = measure(
                getattr(a, name), a.root.resolve(), request, a.workspace
            )
            require(
                results.setdefault(name, (ident, data)) == (ident, data),
                f"unstable {name} graph",
            )
            samples[name].append(metrics)
    (left, old), (right, new) = results["before"], results["after"]
    require(left == right, "language or protocol mismatch")
    medians = {
        k: {m: statistics.median(x[m] for x in rows) for m in rows[0]}
        for k, rows in samples.items()
    }
    print(
        json.dumps(
            {
                "language": left[0],
                "protocol": left[1],
                "quality": compare(old, new),
                "median": medians,
                "runs": samples,
            },
            indent=2,
        )
    )
    return int(a.strict and old != new)


if __name__ == "__main__":
    sys.exit(main())
