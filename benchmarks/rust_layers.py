"""Run from repository root. Arguments: release binary, Patchbay, output directory, modes."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import time


def audit(cache, dest):
    """Match Rust call sites to definition coordinates independently of snapshot IDs."""
    header, data = (cache / "sources").read_bytes()[8:].split(b"\n", 1)
    files = json.loads(data[len(json.loads(header)["snapshot"]["files"]) * 2048:])["files"]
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
                rows.append(dict(site=site, caller=[path, func["line"], func["col"]],
                                 name=call["name"], syntax=syntax, confirmed=saved.get(site)))
    dest.write_text(json.dumps(rows, indent=1))


def measure(binary, patchbay, output, mode, trial, patch):
    with tempfile.TemporaryDirectory() as tmp:
        d = Path(tmp).resolve()
        root = d / "project"
        root.mkdir()
        home = d / "home"
        home.mkdir()
        if patch:
            archive = sp.check_output(["git", "-C", patchbay, "archive", "bbd28b5"])
            sp.run(["tar", "-xf", "-", "-C", root], input=archive, check=True)
            source = root / "src-tauri/src/commands/mod.rs"
            target, caller = "open_catalog_repository", "snapshot"
        else:
            (root / "Cargo.toml").write_text('[package]\nname="fixture"\nversion="0.1.0"\nedition="2021"\n')
            (root / "src").mkdir()
            source = root / "src/lib.rs"
            source.write_text("mod a;\nuse a::work as run;\npub fn entry(x: &a::Item) { run(); x.save(); }\n")
            (root / "src/a.rs").write_text("pub fn work() {}\npub struct Item;\nimpl Item { pub fn save(&self) { work(); } }\n")
            target, caller = "work", "entry"
        state = root / ".codegraph"
        state.mkdir(mode=0o700)
        cache = state / "cache"
        trace = d / "trace"
        trace.touch()
        wrapper = d / "server"
        wrapper.write_text(f'#!/bin/sh\necho START >> "{trace}"\ntee -a "{trace}" | rust-analyzer "$@"\n')
        wrapper.chmod(0o700)
        if mode == "missing":
            wrapper = d / "absent"
        config = d / "config.toml"
        policy = "" if mode in ("legacy-syntax", "normal", "missing") else (
            f'[analysis.rust]\nmode="{mode}"\nservers=["rust-analyzer"]\n')
        config.write_text(f'[rust]\ncommand=["{wrapper}"]\n' + policy)
        config.chmod(0o600)
        env = dict(os.environ, HOME=str(home), TMPDIR=str(d),
                   CARGO_HOME=str(Path.home()/".cargo"), RUSTUP_HOME=str(Path.home()/".rustup"),
                   CARGO_NET_OFFLINE="true", CARGO_TARGET_DIR=str(d/"target"),
                   CARGO_BUILD_BUILD_DIR=str(d/"objects"))
        cg = d / "cg"
        cg.symlink_to(binary)

        def run(case, args, short=False):
            offset = trace.stat().st_size
            cmd = [cg if short else binary, *args.split(), "--config", config,
                   "--lang", "rust", "--depth", "1", "--idle", "8", "--timeout", "20"]
            start = time.monotonic()
            p = sp.Popen(cmd, env=env, cwd=root, stdout=sp.PIPE, stderr=sp.PIPE)
            peak = 0
            first = None
            if case in ("cold", "edit"):
                while p.poll() is None:
                    if first is None and (cache/"sources").exists():
                        first = time.monotonic()-start
                    rows = sp.check_output(["ps", "-axo", "pid=,ppid=,rss="]).splitlines()
                    processes = [tuple(map(int, row.split())) for row in rows]
                    ids = {p.pid}
                    for _ in range(8):
                        ids.update(i for i, parent, _ in processes if parent in ids)
                    peak = max(peak, sum(r for i, _, r in processes if i in ids))
                    time.sleep(.005)
            out, err = p.communicate(timeout=60)
            ms = round((time.monotonic()-start)*1000, 2)
            with trace.open("rb") as f:
                f.seek(offset)
                data = f.read()
            row = dict(mode=mode, patch=patch, trial=trial, case=case, args=args,
                       ms=ms, first_ms=round(first*1000, 2) if first else ms,
                       rss_kib=peak or None, starts=data.count(b"START\n"),
                       messages=data.count(b"Content-Length:"), exit=p.returncode,
                       tokens=(len(out)+2)//3, out=out.decode(), err=err.decode(),
                       bytes=sum(x.stat().st_size for x in cache.rglob("*") if x.is_file()),
                       enriched=any(cache.glob("semantic-*-rust")))
            with output.open("a") as f:
                print(json.dumps(row).replace(str(d), "TEMP").replace(str(Path.home()), "HOME"), file=f)
            if case in ("cold", "edit"):
                print(mode, patch, trial, case, ms, row["enriched"], err[:180], flush=True)

        index = "index --syntax-only" if mode == "legacy-syntax" else "index"
        run("cold", index)
        if trial == 0:
            audit(cache, output.with_suffix(f".{patch}.sites.json"))
        with source.open("a") as f:
            f.write("\n")
        run("edit", index)
        if trial:
            return
        if patch:
            run("edges", "ipc --json")
        for op in ["def", "refs", "callers", "callees", "impact", "impact --effects", "relations", "ipc"]:
            if op == "ipc" and not patch:
                continue
            query = op + " " + (caller if op == "callees" else target)
            for flag in ["--no-agent", "--agent"]:
                for budget in ["", " --max-tokens 120"]:
                    run(op, query + " " + flag + budget)
            run("cg", query, True)
            run("compact", query + " --compact")
        for _ in range(20):
            for flag in ["--no-agent", "--agent"]:
                run("hot", "callers " + target + " " + flag)


if __name__ == "__main__":
    binary, project, dest = map(Path, sys.argv[1:4])
    for mode in sys.argv[4:]:
        for patch in [False, True]:
            for trial in range(3):
                measure(binary.resolve(), project, dest/f"{mode}.jsonl", mode, trial, patch)
