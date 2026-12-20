"""Serial Linux runner for trusted sources. No GitHub credentials needed."""

import concurrent.futures
import hashlib
import json
import os
import platform
import resource
import shutil
import signal
import subprocess as sp
import tempfile
import time
import traceback
from pathlib import Path

JOB = Path.cwd()
POOL = JOB.parent / "pool"
OUT = JOB / "output"


def execute(*cmd, cwd=JOB, env=None, capture=False, timeout=900):
    p = sp.run(
        cmd,
        cwd=cwd,
        env=env,
        stdout=sp.PIPE if capture else None,
        timeout=timeout,
        check=True,
        text=True,
    )
    return p.stdout.strip() if capture else None


def prepare_project(name, project):
    repo = POOL / "repos" / name / project["sha"]
    if not (repo / ".git").exists():
        repo.mkdir(parents=True, exist_ok=True)
        execute("git", "init", "-q", repo)
    if sp.run(
        ["git", "-C", repo, "cat-file", "-e", project["sha"] + "^{commit}"],
        stderr=sp.DEVNULL,
        check=False,
    ).returncode:
        execute(
            "git",
            "fetch",
            "-q",
            "--depth=1",
            "https://github.com/" + project["repo"] + ".git",
            project["sha"],
            cwd=repo,
        )
    execute("git", "checkout", "-q", "--detach", project["sha"], cwd=repo)
    if execute("git", "rev-parse", "HEAD", cwd=repo, capture=True) != project["sha"]:
        raise ValueError("Unexpected revision")
    return repo


def setup(config):
    v = config["toolchain"]
    os.environ.update(
        RUSTUP_TOOLCHAIN=v,
        CARGO_INCREMENTAL="0",
        CARGO_BUILD_JOBS="4",
        CARGO_TERM_QUIET="true",
        GIT_TERMINAL_PROMPT="0",
    )
    if not shutil.which("rustup"):
        execute("curl", "-fsSL", "https://sh.rustup.rs", "-o", "rustup.sh")
        execute(
            "sh",
            "rustup.sh",
            "-y",
            "--profile",
            "minimal",
            "--default-toolchain",
            "none",
            "--no-modify-path",
        )
    if not (POOL / ("rust-" + v)).exists():
        execute(
            "rustup",
            "toolchain",
            "install",
            v,
            "--profile",
            "minimal",
            "--component",
            "rust-analyzer,rust-src",
        )
        (POOL / ("rust-" + v)).touch()


def setup_graphify(config):
    if "graphify" in config["modes"] or not config["modes"]:
        env = POOL / ("python-" + config["graphify"])
        if not (env / "bin/graphify").exists():
            if shutil.which("uv"):
                execute("uv", "venv", env)
                execute(
                    "uv",
                    "pip",
                    "install",
                    "--python",
                    env / "bin/python",
                    "graphifyy==" + config["graphify"],
                )
            else:
                execute("python3", "-m", "venv", env)
                execute(
                    env / "bin/pip", "install", "-q", "graphifyy==" + config["graphify"]
                )
        os.environ["PATH"] = str(env / "bin") + ":" + os.environ["PATH"]
        if config["graphify"] not in execute("graphify", "--version", capture=True):
            raise ValueError("Graphify version mismatch")


def build(config):
    binaries = {}
    for label, item in config["builds"].items():
        root = JOB / label
        cache = POOL / "bin" / config["toolchain"] / item["digest"]
        cache.mkdir(parents=True, exist_ok=True)
        binary = cache / "codegraph"
        item["cached"] = binary.is_file()
        target = POOL / "target"
        for name, path in [
            ("codegraph", "Cargo.toml"),
            ("codegraph-ra", "tools/ra-native/Cargo.toml"),
        ]:
            if name != "codegraph" and "native" not in config["modes"]:
                continue
            if not (cache / name).exists():
                if name == "codegraph-ra" and shutil.disk_usage(JOB).free < 6 * 1024**3:
                    raise RuntimeError("Native needs additional build space")
                print("Building", label, name, flush=True)
                execute(
                    "cargo",
                    "build",
                    "--release",
                    "--locked",
                    "--bin",
                    name,
                    "--manifest-path",
                    path,
                    "--target-dir",
                    target,
                    cwd=root,
                )
                shutil.copy2(target / "release" / name, cache / (name + ".tmp"))
                (cache / (name + ".tmp")).replace(cache / name)
        item["version"] = execute(binary, "-V", capture=True)
        item["binary_sha256"] = hashlib.sha256(binary.read_bytes()).hexdigest()
        binaries[label] = binary
    return binaries


def point(file, node):
    return (file["path"], node["line"], node["col"])


def graph(cache, layer_kind="semantic"):
    with (cache / "sources").open("rb") as f:
        f.seek(8)
        header = json.loads(f.readline())
        f.seek(2048 * len(header["snapshot"]["files"]), 1)
        files = json.load(f)["files"]
    saved = {}
    for layer in cache.glob(layer_kind + "-1-*"):
        if layer.is_file() and layer.suffix not in {".lock", ".tmp"}:
            data = json.loads(layer.read_bytes()[8:])
            saved.update((tuple(a), tuple(b)) for a, b in data.get("calls", []))
    sites = set()
    confirmed = set()
    static = set()
    conflicts = 0
    for file in files:
        for func in file["functions"]:
            caller = point(file, func)
            for call in func["calls"]:
                if call["callback"]:
                    continue
                site = point(file, call)
                dest = None
                if call["to"] is not None:
                    i, j = call["to"]
                    dest = point(files[i], files[i]["functions"][j])
                    static.add((site, dest))
                if site in saved:
                    conflicts += int(dest is not None and dest != saved[site])
                    dest = saved[site]
                    confirmed.add((site, dest))
                if dest:
                    sites.add((caller, site, dest))
    bridges = {json.dumps(edge, sort_keys=True) for edge in header.get("edges", [])}
    return (
        sites,
        bridges,
        {
            "confirmed_sites": len(confirmed),
            "matching_sites": len(confirmed & static),
            "conflicts": conflicts,
            "registry": header.get("analyzers", []),
        },
    )


def rss(pid):
    pending = [pid]
    seen = set()
    kb = 0
    while pending:
        child = pending.pop()
        if child in seen:
            continue
        seen.add(child)
        proc = Path("/proc") / str(child)
        try:
            kb += (
                int((proc / "statm").read_text().split()[1])
                * os.sysconf("SC_PAGE_SIZE")
                // 1024
            )
            for task in (proc / "task").iterdir():
                pending.extend(map(int, (task / "children").read_text().split()))
        except (OSError, IndexError):
            pass
    return kb


def cpu():
    r = resource.getrusage(resource.RUSAGE_CHILDREN)
    return r.ru_utime + r.ru_stime


def measure(cmd, repo, env, log, timeout=1200):
    before = cpu()
    peak = 0
    with log.open("w") as f:
        start = time.monotonic()
        p = sp.Popen(
            cmd, env=env, cwd=repo, stdout=f, stderr=sp.STDOUT, start_new_session=True
        )
        try:
            while p.poll() is None:
                if time.monotonic() - start > timeout:
                    raise TimeoutError(str(cmd[1]))
                peak = max(peak, rss(p.pid))
                time.sleep(0.05)
        finally:
            if p.poll() is None:
                os.killpg(p.pid, signal.SIGKILL)
                p.wait()
    return {
        "seconds": round(time.monotonic() - start, 3),
        "cpu_seconds": round(cpu() - before, 3),
        "peak_mib": round(peak / 1024, 2),
        "exit": p.returncode,
    }


def config_file(path, project, mode):
    path.write_text(
        "".join(
            f'[{lang}]\nmode="{mode}"\ndynamic_fallback=false\n[{lang}-lsp]\nenabled={str(mode in ("dynamic", "indexed")).lower()}\ncommand={json.dumps(cmd)}\n'
            for lang, cmd in project["servers"].items()
        )
    )
    path.chmod(0o600)


def publication(cache):
    # Small edits publish an overlay. Larger edits replace the base index.
    stamps = []
    for name in ("sources", "changes"):
        try:
            info = (cache / name).stat()
            stamps.append((info.st_ino, info.st_mtime_ns))
        except FileNotFoundError:
            stamps.append(None)
    return tuple(stamps)


def query_check(binary, repo, env, args, project, mode):
    edit = repo / project.get("edit", "")
    if not edit.resolve().is_relative_to(repo.resolve()):
        raise ValueError("Unsafe edit")
    cache = repo / ".codegraph/cache"
    if mode == "watch":
        if not edit.is_file():
            raise ValueError("Missing file for watch probe")
        proc = sp.Popen(
            [binary, "watch", "--foreground", *args],
            cwd=repo,
            env=env,
            stdout=sp.DEVNULL,
        )
        try:
            deadline = time.monotonic() + 180
            while not (cache / "session-state").exists():
                if proc.poll() is not None or time.monotonic() > deadline:
                    raise RuntimeError("Watch startup")
                time.sleep(0.1)
            stamp = publication(cache)
            start = time.monotonic()
            with edit.open("a") as f:
                f.write("\n")
            while publication(cache) == stamp:
                if proc.poll() is not None:
                    raise RuntimeError("Watcher stopped during edit")
                if time.monotonic() - start > 60:
                    raise TimeoutError("Edit not indexed")
                time.sleep(0.05)
            return {"edit_seconds": round(time.monotonic() - start, 3)}
        finally:
            proc.terminate()
            proc.wait(timeout=30)
    results = []
    for _ in range(2):
        start = time.monotonic()
        r = sp.run(
            [binary, *project["query"], "--json", *args],
            cwd=repo,
            env=env,
            capture_output=True,
            check=False,
            timeout=180,
        )
        if r.returncode not in (0, 2):
            raise RuntimeError("Query failed")
        data = json.loads(r.stdout)
        results.append(
            {
                "seconds": round(time.monotonic() - start, 3),
                "exit": r.returncode,
                "status": data.get("status"),
                "errors": data.get("errors", [])[:5],
                "diagnostics": r.stderr.decode(errors="replace")[:500],
                "rows": len(data.get("rows", [])),
                "digest": hashlib.sha256(
                    json.dumps(data.get("rows", []), sort_keys=True).encode()
                ).hexdigest(),
            }
        )
    return {"queries": results, "stable": results[0]["digest"] == results[1]["digest"]}


def delta(before, after):
    removed = before - after
    added = after - before
    changed = len({(a, b) for a, b, c in removed} & {(a, b) for a, b, c in added})
    return {
        "added": len(added),
        "lost": len(removed),
        "retargeted": changed,
        "shared": len(before & after),
    }


def run_cases(config, repos, binaries, result):
    import summary

    for project, source in repos.items():
        spec = config["projects"][project]
        for trial in range(1, config["trials"] + 1):
            graphs = {}
            external = {}
            gf = OUT / f"{project}-{trial}-graph.json"
            stages = [
                (label, m)
                for label in sorted(binaries, reverse=trial % 2 == 0)
                for m in config["modes"]
                if m != "graphify"
            ]

            stages.sort(key=lambda pair: pair[1] != "syntax")
            if "graphify" in config["modes"]:
                stages.insert(0, ("external", "graphify"))
            for label, mode in stages:
                if mode not in (
                    "syntax",
                    "indexed",
                    "native",
                    "dynamic",
                    "watch",
                    "graphify",
                ):
                    raise ValueError(mode)
                binary = binaries.get(label, binaries["candidate"])
                key = f"{project}-{trial}-{label}-{mode}"
                print("Running", key, flush=True)
                row = {
                    "project": project,
                    "trial": trial,
                    "mode": mode,
                    "build": label,
                    "status": "failed",
                }
                result["rows"].append(row)
                try:
                    row["disk_free_before"] = shutil.disk_usage(JOB).free
                    if row["disk_free_before"] < 2 * 1024**3:
                        raise RuntimeError("Less than 2 GiB available")
                    with tempfile.TemporaryDirectory(dir=POOL) as tmp:
                        base = Path(tmp)
                        repo = base / "repo"
                        repo.mkdir()
                        execute(
                            "git",
                            "checkout-index",
                            "-a",
                            "--prefix=" + str(repo) + "/",
                            cwd=source,
                        )
                        home = base / "home"
                        home.mkdir()
                        env = dict(
                            os.environ,
                            HOME=str(home),
                            TMPDIR=str(base),
                            XDG_CONFIG_HOME=str(home),
                            CARGO_HOME=str(Path.home() / ".cargo"),
                            RUSTUP_HOME=str(Path.home() / ".rustup"),
                            CARGO_NET_OFFLINE="true",
                            CARGO_TARGET_DIR=str(base / "target"),
                            CODEGRAPH_SESSION=key,
                        )
                        cfg = base / "settings.toml"
                        config_file(
                            cfg,
                            spec,
                            mode if mode in ("indexed", "dynamic") else "syntax",
                        )
                        args = ["--config", cfg]
                        if mode == "graphify":
                            cmd = ["graphify", "extract", ".", "--code-only"]
                        else:
                            (repo / ".codegraph").mkdir(mode=0o700)
                            cmd = [binary, "index", *args]
                            if mode in ("syntax", "dynamic", "watch"):
                                cmd.append("--syntax-only")
                            if mode == "native":
                                args.extend(
                                    ["--rust-native", binary.with_name("codegraph-ra")]
                                )
                                cmd = [binary, "index", *args]
                            if mode == "indexed":
                                cmd.extend(
                                    [
                                        "--timeout",
                                        "180",
                                        "--index-timeout",
                                        "1050",
                                        "--rpc-timeout",
                                        "120",
                                    ]
                                )
                        if mode == "indexed":
                            row["rpc_timeout"] = 120
                        row.update(measure(cmd, repo, env, OUT / (key + ".log")))
                        if (
                            mode == "indexed"
                            and "semantic index unavailable"
                            in (OUT / (key + ".log")).read_text()
                            and "timeout" in (OUT / (key + ".log")).read_text()
                        ):
                            row["first_attempt"] = {
                                metric: row[metric]
                                for metric in (
                                    "seconds",
                                    "cpu_seconds",
                                    "peak_mib",
                                    "exit",
                                )
                            }
                            retry = measure(cmd, repo, env, OUT / (key + "-resume.log"))
                            row["seconds"] += retry["seconds"]
                            row["cpu_seconds"] += retry["cpu_seconds"]
                            row["peak_mib"] = max(row["peak_mib"], retry["peak_mib"])
                            row["exit"] = retry["exit"]
                        if row["exit"]:
                            raise RuntimeError(key + " returned " + str(row["exit"]))

                        def inspect(*op, binary=binary, args=args, repo=repo, env=env):
                            return json.loads(
                                execute(
                                    binary,
                                    *op,
                                    *args,
                                    "--json",
                                    cwd=repo,
                                    env=env,
                                    capture=True,
                                )
                            )

                        if mode == "graphify":
                            shutil.move(repo / "graphify-out/graph.json", gf)
                            if len(stages) == 1:
                                row.update(
                                    inspect("dev", "diff", "--graph", gf)["graphify"]
                                )
                            external = row
                            row["status"] = "ok"
                        else:
                            if mode in ("dynamic", "watch"):
                                row.update(
                                    query_check(binary, repo, env, args, spec, mode)
                                )
                            stats = inspect("dev", "stats")
                            state = inspect("index", "--status")
                            row.update(stats["codegraph"])
                            if mode == "native" and not any(
                                (repo / ".codegraph/cache").glob("native-*")
                            ):
                                raise RuntimeError("Missing native layer")
                            row["index_bytes"] = sum(
                                f.stat().st_size
                                for f in (repo / ".codegraph/cache").iterdir()
                                if f.is_file()
                            )
                            row.update(
                                skipped=state.get("skipped", 0),
                                languages=state.get("languages", {}),
                                layers=stats.get("semantic_layers", []),
                            )
                            row["status"] = "ok"
                            if mode == "dynamic" and (
                                not row["stable"]
                                or any(q["exit"] for q in row["queries"])
                            ):
                                row["status"] = "partial"
                            if mode == "indexed" and (
                                not spec["servers"]
                                or any(
                                    row["languages"].get(l, {}).get("state")
                                    != "current"
                                    for l in spec["servers"]
                                )
                            ):
                                row["status"] = "partial"
                            if mode in ("syntax", "indexed", "native"):
                                cache = repo / ".codegraph/cache"
                                sites, bridges, metrics = graph(
                                    cache, "native" if mode == "native" else "semantic"
                                )
                                row.update(metrics)
                                row["sites"] = len(sites)
                                graphs[label, mode] = (sites, bridges)
                                if mode == "indexed" and (label, "syntax") in graphs:
                                    row["vs_syntax"] = delta(
                                        graphs[label, "syntax"][0], sites
                                    )
                            if gf.exists() and external.get("status") == "ok":
                                diff = inspect("dev", "diff", "--graph", gf)
                                external.update(diff["graphify"])
                                row["shared"] = diff["shared"]["pairs"]
                                row["comparison_warnings"] = diff.get("warnings", [])
                                if diff["codegraph"]["pairs"] != row["pairs"]:
                                    row["shared"] = None
                        print(
                            key,
                            row["status"],
                            row.get("pairs"),
                            row["seconds"],
                            row["peak_mib"],
                            flush=True,
                        )
                except (
                    OSError,
                    RuntimeError,
                    ValueError,
                    LookupError,
                    sp.SubprocessError,
                    shutil.Error,
                ) as e:
                    traceback.print_exc()
                    result["errors"].append(key + ": " + str(e))
                    row["status"] = "failed"
                summary.write(OUT, result)
            gf.unlink(missing_ok=True)
            for mode in ("syntax", "indexed", "native"):
                if ("baseline", mode) in graphs and ("candidate", mode) in graphs:
                    a, b = graphs["baseline", mode], graphs["candidate", mode]
                    change = delta(a[0], b[0])
                    samples = {
                        r["build"]: r
                        for r in result["rows"]
                        if r["mode"] == mode
                        and r["project"] == project
                        and r["trial"] == trial
                    }
                    if any(sample["status"] != "ok" for sample in samples.values()):
                        continue
                    for metric in ("seconds", "peak_mib"):
                        base = samples["baseline"][metric]
                        if base:
                            change[metric + "_pct"] = round(
                                100 * (samples["candidate"][metric] / base - 1), 2
                            )
                    change.update(
                        bridge_added=len(b[1] - a[1]), bridge_lost=len(a[1] - b[1])
                    )
                    result.setdefault("comparisons", []).append(
                        dict(project=project, mode=mode, trial=trial, **change)
                    )


def main():
    import summary

    start = time.monotonic()
    config = json.loads((JOB / "config.json").read_text())
    POOL.mkdir(exist_ok=True)
    OUT.mkdir(exist_ok=True)
    result = {
        "config": config,
        "platform": platform.platform(),
        "rows": [],
        "errors": [],
        "free_start": shutil.disk_usage(JOB).free,
        "started": time.time(),
    }
    try:
        print("Preparing", list(config["projects"]), flush=True)
        with concurrent.futures.ThreadPoolExecutor(max_workers=3) as pool:
            repos = {
                k: pool.submit(prepare_project, k, v)
                for k, v in config["projects"].items()
            }
            if shutil.disk_usage(JOB).free < 3 * 1024**3:
                raise RuntimeError("Insufficient build space")
            gf_setup = pool.submit(setup_graphify, config)
            setup(config)
            gf_setup.result()
            repos = {k: f.result() for k, f in repos.items()}
            fetches = [
                pool.submit(execute, "cargo", "fetch", "--locked", cwd=repo)
                for repo in repos.values()
                if (repo / "Cargo.toml").exists()
                and any(m in config["modes"] for m in ("indexed", "native", "dynamic"))
            ]
            binaries = build(config)
            for f in fetches:
                f.result()
        result["tools"] = {
            tool: execute(tool, "--version", capture=True)
            for tool in ["rustc", "cargo", "rust-analyzer", "graphify"]
            if shutil.which(tool)
        }
        result["prepare_seconds"] = round(time.monotonic() - start, 2)
        if not config["modes"]:
            result["rows"].append(
                {
                    "project": "all",
                    "mode": "prepare",
                    "seconds": result["prepare_seconds"],
                    "exit": 0,
                }
            )
        else:
            run_cases(config, repos, binaries, result)
    except (
        OSError,
        RuntimeError,
        ValueError,
        LookupError,
        sp.SubprocessError,
        shutil.Error,
    ) as e:
        traceback.print_exc()
        result["errors"].append(str(e))
    result.update(
        free_end=shutil.disk_usage(JOB).free,
        total_seconds=round(time.monotonic() - start, 2),
    )
    summary.write(OUT, result)
    (OUT / "done").touch()
    print("Finished", result["errors"])


if __name__ == "__main__":
    main()
