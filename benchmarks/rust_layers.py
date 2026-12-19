"""Measure Rust indexing, edits and queries on a fixture or a Git snapshot."""

import argparse
import json
import os
import subprocess as sp
import tempfile
import time
from pathlib import Path

from measure import snapshot


def audit(cache, dest):
    """Match Rust call sites to definition coordinates independently of snapshot IDs."""
    header, data = (cache / "sources").read_bytes()[8:].split(b"\n", 1)
    files = json.loads(data[len(json.loads(header)["snapshot"]["files"]) * 2048 :])[
        "files"
    ]
    semantic = next(cache.glob("semantic-*-rust"), None)
    layer = json.loads(semantic.read_bytes()[8:]) if semantic else {}
    saved = {tuple(site): to for site, to in layer.get("calls", [])}
    rows = []
    for module in files:
        path = module["path"]
        if not path.endswith(".rs"):
            continue
        for func in module["functions"]:
            for call in func["calls"]:
                if call["callback"]:
                    continue
                site = (path, call["line"], call["col"])
                syntax = None
                if call["to"] is not None:
                    i, j = call["to"]
                    to = files[i]["functions"][j]
                    syntax = [files[i]["path"], to["line"], to["col"]]
                rows.append(
                    {
                        "site": site,
                        "caller": [path, func["line"], func["col"]],
                        "name": call["name"],
                        "syntax": syntax,
                        "confirmed": saved.get(site),
                    }
                )
    dest.write_text(json.dumps(rows, indent=1))
    with dest.with_suffix(".jsonl").open("x") as stream:
        for row in rows:
            target = row["confirmed"] or row["syntax"]
            if target:
                print(
                    json.dumps([*row["caller"], *row["site"][1:], *target, False]),
                    file=stream,
                )


def measure(options, output, mode, trial):
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp).resolve()
        root = d / "project"
        root.mkdir()
        home = d / "home"
        home.mkdir()
        if options.project:
            revision = snapshot(options.project, options.revision, root)
            source = (root / options.source).resolve(strict=True)
            if (
                not source.is_relative_to(root)
                or not source.is_file()
                or source.suffix != ".rs"
            ):
                raise ValueError("Choose a Rust file inside the snapshot")
            target, caller = options.target, options.caller
        else:
            revision = "fixture"
            (root / "Cargo.toml").write_text(
                '[package]\nname="fixture"\nversion="0.1.0"\nedition="2021"\n'
            )
            (root / "src").mkdir()
            source = root / "src/lib.rs"
            source.write_text(
                "mod a;\nuse a::work as run;\npub fn entry(x: &a::Item) { run(); x.save(); }\n"
            )
            (root / "src/a.rs").write_text(
                "pub fn work() {}\npub struct Item;\nimpl Item { pub fn save(&self) { work(); } }\n"
            )
            target, caller = "work", "entry"
        state = root / ".codegraph"
        state.mkdir(mode=0o700, exist_ok=True)
        cache = state / "cache"
        trace = d / "trace"
        trace.touch()
        wrapper = d / "server"
        wrapper.write_text(
            f'#!/bin/sh\necho START >> "{trace}"\ntee -a "{trace}" | rust-analyzer "$@"\n'
        )
        wrapper.chmod(0o700)
        if mode == "missing":
            wrapper = d / "absent"
        config = d / "config.toml"
        policy = "indexed" if mode == "missing" else mode
        config.write_text(
            f'[rust]\nmode="{policy}"\n[rust-lsp]\nenabled=true\n'
            f"command=[{json.dumps(str(wrapper))}]\n"
        )
        config.chmod(0o600)
        env = dict(
            os.environ,
            HOME=str(home),
            TMPDIR=str(d),
            CARGO_HOME=str(Path.home() / ".cargo"),
            RUSTUP_HOME=str(Path.home() / ".rustup"),
            CARGO_NET_OFFLINE="true",
            CARGO_TARGET_DIR=str(d / "target"),
            CARGO_BUILD_BUILD_DIR=str(d / "objects"),
        )
        binary = options.binary.resolve(strict=True)
        cg = d / "cg"
        cg.symlink_to(binary)

        def run(case, args, short=False):
            offset = trace.stat().st_size
            cmd = [
                cg if short else binary,
                *args.split(),
                "--config",
                config,
                "--lang",
                "rust",
                "--depth",
                "1",
                "--idle",
                "8",
                "--timeout",
                "20",
            ]
            start = time.monotonic()
            with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
                p = sp.Popen(cmd, env=env, cwd=root, stdout=stdout, stderr=stderr)
                peak = 0
                first = None
                if case in ("cold", "edit"):
                    while p.poll() is None:
                        if time.monotonic() - start > 180:
                            p.kill()
                            p.wait()
                            raise TimeoutError(args)
                        if first is None and (cache / "sources").exists():
                            first = time.monotonic() - start
                        rows = sp.check_output(
                            ["ps", "-axo", "pid=,ppid=,rss="]
                        ).splitlines()
                        processes = [tuple(map(int, row.split())) for row in rows]
                        ids = {p.pid}
                        for _ in range(8):
                            ids.update(i for i, parent, _ in processes if parent in ids)
                        peak = max(peak, sum(r for i, _, r in processes if i in ids))
                        time.sleep(0.005)
                try:
                    p.wait(timeout=60)
                except sp.TimeoutExpired:
                    p.kill()
                    p.wait()
                    raise
                stdout.seek(0)
                stderr.seek(0)
                out, err = stdout.read(), stderr.read()
            ms = round((time.monotonic() - start) * 1000, 2)
            with trace.open("rb") as f:
                f.seek(offset)
                data = f.read()
            row = {
                "mode": mode,
                "revision": revision,
                "trial": trial,
                "case": case,
                "args": args,
                "ms": ms,
                "first_ms": round(first * 1000, 2) if first else ms,
                "rss_kib": peak or None,
                "starts": data.count(b"START\n"),
                "messages": data.count(b"Content-Length:"),
                "exit": p.returncode,
                "tokens": (len(out) + 2) // 3,
                "out": out.decode(),
                "err": err.decode(),
                "bytes": sum(x.stat().st_size for x in cache.rglob("*") if x.is_file()),
                "enriched": any(cache.glob("semantic-*-rust")),
            }
            with output.open("a") as f:
                print(
                    json.dumps(row)
                    .replace(str(d), "TEMP")
                    .replace(str(Path.home()), "HOME"),
                    file=f,
                )
            if case in ("cold", "edit"):
                if p.returncode:
                    raise sp.CalledProcessError(p.returncode, cmd, out, err)
                print(
                    mode,
                    revision,
                    trial,
                    case,
                    ms,
                    row["enriched"],
                    err[:180],
                    flush=True,
                )

        index = "index"
        run("cold", index)
        if trial == 0:
            audit(cache, output.with_suffix(".sites.json"))
        with source.open("a") as f:
            f.write("\n")
        run("edit", index)
        if trial:
            return
        if options.ipc:
            run("edges", "ipc --json")
        for op in [
            "def",
            "refs",
            "callers",
            "callees",
            "impact",
            "impact --effects",
            "relations",
            "ipc",
        ]:
            if op == "ipc" and not options.ipc:
                continue
            query = op + " " + (caller if op == "callees" else target)
            flags = (
                ["--no-agent", "--agent"]
                if op.split()[0] in ("impact", "callers", "callees")
                else ["--no-agent"]
            )
            for flag in flags:
                for budget in ["", " --max-tokens 120"]:
                    run(op, query + " " + flag + budget)
            run("cg", query, True)
            run("compact", query + " --compact")
        for _ in range(options.hot):
            for flag in ["--no-agent", "--agent"]:
                run("hot", "callers " + target + " " + flag)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("dest", type=Path)
    parser.add_argument(
        "modes", nargs="+", choices=["syntax", "indexed", "dynamic", "missing"]
    )
    parser.add_argument("--project", type=Path)
    parser.add_argument("--revision", default="HEAD")
    parser.add_argument("--source", type=Path)
    parser.add_argument("--target")
    parser.add_argument("--caller")
    parser.add_argument("--ipc", action="store_true")
    parser.add_argument("--trials", type=int, default=3)
    parser.add_argument("--hot", type=int, default=20)
    args = parser.parse_args()
    if any([args.project, args.source, args.target, args.caller]) and not all(
        [args.project, args.source, args.target, args.caller]
    ):
        parser.error("Provide --project, --source, --target and --caller together")
    if args.trials < 1 or args.hot < 0:
        parser.error("Use positive trials and nonnegative hot repetitions")
    args.dest.mkdir(parents=True)
    for mode in args.modes:
        for trial in range(args.trials):
            measure(args, args.dest / f"{mode}.jsonl", mode, trial)


if __name__ == "__main__":
    main()
