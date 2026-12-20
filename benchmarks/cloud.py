"""Local controller. One named Codespace per series. Never push a branch."""

import argparse
import fcntl
import hashlib
import json
import os
import re
import secrets
import shutil
import subprocess as sp
import tarfile
import tempfile
import time
from calendar import monthrange
from datetime import UTC, datetime
from pathlib import Path

BASE = Path(__file__).resolve().parent
ROOT = BASE.parent
STORE = BASE / "results" / "cloud"
STATE = STORE / "active.json"
MACHINE = "standardLinux32gb"
PROJECTS = BASE / "projects" / "cloud.json"
SOURCE = [
    "Cargo.toml",
    "Cargo.lock",
    "config.toml",
    "crates",
    "src",
    "skills/codegraph",
    "tools/ra-native",
]
LANGUAGES = {"rust", "typescript", "python", "dart", "swift", "css", "html"}


def run(*args, **kw):
    return sp.check_output(args, timeout=kw.pop("timeout", 120), **kw).decode().strip()


def retry_read(operation, *args):
    for delay in (1, 3, 0):
        try:
            return operation(*args)
        except (sp.SubprocessError, OSError):
            if not delay:
                raise
            time.sleep(delay)


def api(path, *args):
    data = run("gh", "api", path, *args) if args else retry_read(run, "gh", "api", path)
    return json.loads(data) if data else {}


def save(path, obj):
    tmp = path.with_suffix(".new")
    tmp.write_text(json.dumps(obj, indent=2) + "\n")
    tmp.replace(path)


def usage():
    try:
        result = api(
            "users/"
            + run("gh", "api", "user", "--jq", ".login")
            + "/settings/billing/usage/summary"
        )
        return {
            "period": result["timePeriod"],
            "items": [
                i for i in result["usageItems"] if i["product"].lower() == "codespaces"
            ],
        }
    except (sp.CalledProcessError, KeyError):
        return None


def billing_totals(snapshot):
    compute = storage = net = 0.0
    for item in snapshot["items"]:
        sku = item["sku"].lower()
        net += float(item.get("netAmount", 0))
        quantity = float(item.get("grossQuantity", item.get("quantity", 0)))
        cores = re.search(r"compute_d(\d+)$", sku) or re.search(r"(\d+)[ -]*core", sku)
        if cores:
            compute += quantity * int(cores[1])
        elif "storage" in sku:
            storage += quantity
        elif "compute" in sku and quantity:
            raise ValueError("Unknown compute SKU: " + sku)
    return compute, storage, net


def check_budget(before, minutes):
    if before is None:
        raise RuntimeError("Cannot check GitHub usage. Check user access.")
    compute, storage, _ = billing_totals(before)
    if compute + 4 * minutes / 60 > 120 or storage + 35 * minutes / (60 * 28 * 24) > 15:
        raise ValueError("Insufficient free allowance")


def elapsed(s):
    return s.get("seconds", 0) + (time.time() - s["started"] if s.get("started") else 0)


def verify(s):
    info = api("user/codespaces/" + s["name"])
    if (info["id"], info["repository"]["full_name"].lower(), info["display_name"]) != (
        s["id"],
        s["repo"].lower(),
        s["series"],
    ):
        raise ValueError("Codespace identity mismatch")
    if "created_at" in info:
        s.setdefault("created", datetime.fromisoformat(info["created_at"]).timestamp())
    return info["state"]


def wait(s, states):
    for _ in range(90):
        state = verify(s)
        if state in states:
            return
        if state in ("Failed", "Deleted", "Unusable"):
            raise RuntimeError(state)
        time.sleep(2)
    raise TimeoutError(state)


def stop(s):
    if verify(s) not in ("Shutdown", "ShuttingDown"):
        api("user/codespaces/" + s["name"] + "/stop", "-X", "POST")
    wait(s, {"Shutdown"})
    s["seconds"] = elapsed(s)
    s["started"] = None
    save(STATE, s)


def remote(s, command, **kwargs):
    return run(
        "gh",
        "codespace",
        "ssh",
        "-c",
        s["name"],
        "--",
        "-T",
        "-o",
        "ForwardAgent=no",
        "set -e; umask 077; mkdir -p /workspaces/"
        + s["series"]
        + "; cd /workspaces/"
        + s["series"]
        + "; "
        + command,
        **kwargs,
    )


def start(args):
    if STATE.exists():
        s = json.loads(STATE.read_text())
        if "name" not in s:
            matches = [
                c
                for c in api("user/codespaces?per_page=100")["codespaces"]
                if c["display_name"] == s["series"]
                and c["repository"]["full_name"].lower() == s["repo"].lower()
            ]
            if len(matches) != 1:
                raise RuntimeError(
                    "Unconfirmed create. Inspect gh codespace list before retrying."
                )
            s.update(name=matches[0]["name"], id=matches[0]["id"])
            save(STATE, s)
        if verify(s) == "Shutdown":
            if elapsed(s) >= s["limit"]:
                raise RuntimeError("Budget reached. Use finish to recover reports.")
            s["seconds"] = elapsed(s)
            s["started"] = time.time()
            save(STATE, s)
            api("user/codespaces/" + s["name"] + "/start", "-X", "POST")
    else:
        if not args.free_only:
            raise ValueError(
                "Confirm remaining quota and disabled paid overages with --free-only"
            )
        repo = run(
            "gh",
            "repo",
            "view",
            "--json",
            "nameWithOwner",
            "--jq",
            ".nameWithOwner",
            cwd=ROOT,
        )
        machines = api("repos/" + repo + "/codespaces/machines")["machines"]
        machine = next(m for m in machines if m["name"] == MACHINE and m["cpus"] == 4)
        api("user/codespaces?per_page=1")
        before = usage()
        check_budget(before, args.minutes)
        s = {
            "series": "cg-" + secrets.token_hex(8),
            "repo": repo,
            "machine": machine,
            "started": time.time(),
            "limit": args.minutes * 60,
            "before": before,
            "jobs": [],
        }
        save(STATE, s)
        # Persist the unique label before requesting a VM, even if the connection drops.
        info = api(
            "repos/" + repo + "/codespaces",
            "-X",
            "POST",
            "-f",
            "ref=main",
            "-f",
            "machine=" + MACHINE,
            "-f",
            "display_name=" + s["series"],
            "-F",
            "idle_timeout_minutes=30",
            "-F",
            "retention_period_minutes=1440",
        )
        s.update(name=info["name"], id=info["id"])
        save(STATE, s)
    print(s["series"], s["name"], flush=True)
    try:
        wait(s, {"Available"})
    except BaseException:
        stop(s)
        raise
    return s


def select(args):
    config = json.loads(PROJECTS.read_text())
    projects = config["projects"]
    if args.project:
        projects = {name: projects[name] for name in args.project}
    if args.language:
        projects = {
            k: v for k, v in projects.items() if args.language in v["languages"]
        }
    if args.module or args.changed:
        modules = set(args.module or [])
        if args.changed:
            paths = run(
                "git", "diff", "--name-only", args.baseline, "--", cwd=ROOT
            ).splitlines()
            modules.update(
                p.split("/")[1] if p.startswith("crates/") else "*" for p in paths
            )
        metadata = json.loads(
            run(
                "cargo",
                "metadata",
                "--locked",
                "--no-deps",
                "--format-version",
                "1",
                cwd=ROOT,
            )
        )
        packages = {
            Path(p["manifest_path"]).parent.name: p for p in metadata["packages"]
        }

        # Resolve features independently. A bridge may require multiple features.
        langs = set()
        for module in modules:
            if module != "*" and module not in packages:
                raise ValueError("Unknown module " + module)
        if "*" in modules:
            langs = LANGUAGES
        elif modules:
            dependencies = {}
            for lang in sorted(LANGUAGES):
                tree = run(
                    "cargo",
                    "tree",
                    "--locked",
                    "--no-default-features",
                    "--features",
                    lang,
                    "-p",
                    "codegraph",
                    "--prefix",
                    "none",
                    "-e",
                    "normal",
                    cwd=ROOT,
                )
                for line in tree.splitlines():
                    dependencies.setdefault(line.split()[0], set()).add(lang)
            bridges = {
                "bridge-tauri": {"rust", "typescript"},
                "bridge-dom": {"html", "css", "typescript"},
            }
            for module in modules:
                langs.update(
                    bridges.get(
                        module, dependencies.get(packages[module]["name"], LANGUAGES)
                    )
                )
        projects = {
            k: v for k, v in projects.items() if langs.intersection(v["languages"])
        }
        config["modules"] = sorted(modules)
    if not projects:
        raise ValueError("No matching projects")
    for k, p in projects.items():
        if not (
            re.fullmatch(r"[\w-]+", k)
            and re.fullmatch(r"[\w.-]+/[\w.-]+", p["repo"])
            and re.fullmatch("[a-f0-9]{40}", p["sha"])
        ):
            raise ValueError("Require pinned public GitHub projects")
        if not set(p["languages"]) <= LANGUAGES:
            raise ValueError("Unknown project language")
        if "watch" in args.modes and not p.get("edit"):
            raise ValueError("Watch requires edit")
        if "dynamic" in args.modes and (not p.get("query") or not p["servers"]):
            raise ValueError("Dynamic requires a query and server")
    return dict(config, projects=projects)


def snapshot(ref, dest):
    # Export only tracked build inputs. Never send .git, local settings or project results.
    dest.mkdir()
    if ref == "worktree":
        names = (
            sp.check_output(["git", "ls-files", "-z", "--", *SOURCE], cwd=ROOT)
            .decode()
            .split("\0")
        )
        for name in filter(None, names):
            path = ROOT / name
            if not path.exists():
                continue
            if path.is_symlink() or not path.resolve().is_relative_to(ROOT):
                raise ValueError(name)
            (dest / name).parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(path, dest / name)
    else:
        sha = run(
            "git",
            "rev-parse",
            "--verify",
            "--end-of-options",
            ref + "^{commit}",
            cwd=ROOT,
        )
        with tempfile.TemporaryFile() as f:
            sp.run(["git", "archive", sha, *SOURCE], cwd=ROOT, stdout=f, check=True)
            f.seek(0)
            with tarfile.open(fileobj=f) as t:
                for member in t:
                    if not (member.isfile() or member.isdir()):
                        raise ValueError(member.name)
                    t.extract(member, dest, filter="data")
    h = hashlib.sha256()
    for file in sorted(dest.rglob("*")):
        if file.is_file():
            if file.suffix not in {".toml", ".rs", ".md", ".yaml", ".lock"}:
                raise ValueError(file)
            h.update(
                str(file.relative_to(dest)).encode()
                + b"\0"
                + hashlib.sha256(file.read_bytes()).digest()
            )
    return h.hexdigest()


def bundle(args, folder):
    sp.run(
        [
            "ruff",
            "check",
            "--select",
            "F821",
            BASE / "campaign.py",
            BASE / "summary.py",
        ],
        check=True,
    )
    config = select(args)
    config.update(
        modes=args.modes.split(","),
        trials=args.trials,
        builds={},
        revision=run("git", "rev-parse", "HEAD", cwd=ROOT),
    )
    for label, ref in [
        ("candidate", args.candidate),
        ("baseline", args.baseline if args.action == "compare" else None),
    ]:
        if ref:
            digest = snapshot(ref, folder / label)
            config["builds"][label] = {"ref": ref, "digest": digest}
    for name in ["campaign.py", "summary.py"]:
        shutil.copyfile(BASE / name, folder / name)
    save(folder / "config.json", config)
    scanner = shutil.which("gitleaks") or shutil.which(
        "gitleaks", path=str(Path.home() / ".local/share/mise/installs/gitleaks/latest")
    )
    if not scanner:
        raise RuntimeError("Install gitleaks for source preflight")
    sp.run([scanner, "dir", "--redact", "--no-banner", folder], check=True)
    return config


def transfer(s, job, folder, limit):
    # No inherited credentials for builds or project tools.
    cmd = f'mkdir output; nohup env -i HOME="$HOME" PATH="$HOME/.cargo/bin:$HOME/.local/bin:$PATH" LANG=C.UTF-8 timeout -k 20 {limit} python3 -u campaign.py > output/run.log 2>&1 </dev/null & echo $! > pid'
    with tempfile.TemporaryFile() as archive:
        with tarfile.open(fileobj=archive, mode="w:gz") as tar:
            for p in folder.iterdir():
                tar.add(p, arcname=p.name)
        archive.seek(0)
        digest = hashlib.file_digest(archive, "sha256").hexdigest()
        archive.seek(0)
        remote(
            s,
            f"mkdir {job}; cd {job}; cat > input.tgz; echo '{digest}  input.tgz' | sha256sum -c -; tar xzf input.tgz; rm input.tgz; {cmd}",
            stdin=archive,
        )


class BusyError(RuntimeError):
    pass


def checksum(folder):
    digest = hashlib.sha256()
    for file in sorted((folder / "output").rglob("*")):
        if file.is_file():
            digest.update(str(file.relative_to(folder)).encode() + b"\0")
            with file.open("rb") as stream:
                digest.update(hashlib.file_digest(stream, "sha256").digest())
    return digest.hexdigest()


def verified(folder):
    marker = folder / "verified"
    return (
        (folder / "output/run.log").exists()
        and marker.exists()
        and marker.read_text() == checksum(folder)
    )


def collect(s, job):
    dest = STORE / s["series"] / job
    if verified(dest):
        return dest
    dest.mkdir(parents=True, exist_ok=True)
    result = remote(
        s,
        f"cd {job}; if ! test -f output/done; then if kill -0 $(cat pid) 2>/dev/null; then echo BUSY; exit 0; fi; echo FAILED; fi; tar czf result.tgz output; sha256sum result.tgz",
    )
    if result == "BUSY":
        raise BusyError("Running job")

    digest = result.splitlines()[-1].split()[0]
    with tempfile.TemporaryFile() as f:
        sp.run(
            [
                "gh",
                "codespace",
                "ssh",
                "-c",
                s["name"],
                "--",
                "-T",
                "-o",
                "ForwardAgent=no",
                f"cat /workspaces/{s['series']}/{job}/result.tgz",
            ],
            stdout=f,
            check=True,
            timeout=150,
        )
        f.seek(0)
        if hashlib.file_digest(f, "sha256").hexdigest() != digest:
            raise ValueError("Download checksum mismatch")
        f.seek(0)
        with tarfile.open(fileobj=f) as t:
            for item in t:
                if (
                    not (item.isfile() or item.isdir())
                    or Path(item.name).parts[:1] != ("output",)
                    or ".." in Path(item.name).parts
                ):
                    raise ValueError(item.name)
                t.extract(item, dest, filter="data")
    if not (dest / "output/run.log").is_file():
        raise ValueError("Missing run log")
    if result.startswith("FAILED"):
        (dest / "verified").write_text(checksum(dest))
        print("Recovered failed job logs", job)
        return dest
    results = json.loads((dest / "output/results.json").read_text())
    if (
        not (results["rows"] or results["errors"])
        or not (dest / "output/report.html").stat().st_size
        or not (dest / "output/results.csv").stat().st_size
    ):
        raise ValueError("Incomplete report")
    (dest / "verified").write_text(checksum(dest))
    print(dest / "output/report.html")
    return dest


def finish(s):
    try:
        if any(not verified(STORE / s["series"] / job) for job in s["jobs"]):
            if verify(s) == "Shutdown":
                s["seconds"] = elapsed(s)
                s["started"] = time.time()
                save(STATE, s)
                api("user/codespaces/" + s["name"] + "/start", "-X", "POST")
                wait(s, {"Available"})
            for job in s["jobs"]:
                collect(s, job)
    except BusyError:
        raise
    except BaseException:
        stop(s)
        raise
    if not all(verified(STORE / s["series"] / job) for job in s["jobs"]):
        stop(s)
        raise RuntimeError("Incomplete local backup")
    stop(s)
    if verify(s) != "Shutdown":
        raise RuntimeError("Not stopped")
    api("user/codespaces/" + s["name"], "-X", "DELETE")
    for _ in range(45):
        names = retry_read(
            run,
            "gh",
            "api",
            "--paginate",
            "user/codespaces?per_page=100",
            "--jq",
            ".codespaces[].name",
        ).splitlines()
        if s["name"] not in names:
            s.update(
                after=usage(),
                deleted=time.time(),
                core_hours_estimate=s["seconds"] * s["machine"]["cpus"] / 3600,
            )
            directory = STORE / s["series"]
            directory.mkdir(exist_ok=True)
            save(directory / "receipt.json", s)
            STATE.unlink()
            if any(directory.glob("job-*/output/results.json")):
                report(directory)
            print(
                "Deleted",
                s["name"],
                "estimated core hours",
                round(s["core_hours_estimate"], 4),
            )
            return
        time.sleep(2)
    raise RuntimeError("Deletion not confirmed")


def watch(s, job):
    while elapsed(s) < s["limit"]:
        result = retry_read(
            remote,
            s,
            f"cd {job}; tail -2 output/run.log; if test -f output/done; then echo COMPLETE; elif ! kill -0 $(cat pid) 2>/dev/null; then echo FAILED; fi",
        )
        print(result, flush=True)
        if result.endswith("COMPLETE"):
            dest = collect(s, job)
            if json.loads((dest / "output/results.json").read_text()).get("errors"):
                raise RuntimeError("Partial report downloaded")
            return
        if result.endswith("FAILED"):
            raise RuntimeError("Worker exited. Inspect logs before cleanup.")
        time.sleep(12)
    raise TimeoutError("Series budget reached")


def report(directory):
    import summary

    jobs = []
    for folder in directory.glob("job-*"):
        file = folder / "output/results.json"
        if verified(folder) and file.exists():
            jobs.append(json.loads(file.read_text()))
    if not jobs:
        raise ValueError("No downloaded measurements")
    jobs.sort(key=lambda job: job["started"])
    receipt = directory / "receipt.json"
    data = (
        json.loads(receipt.read_text())
        if receipt.exists()
        else json.loads(STATE.read_text())
    )
    seconds = elapsed(data)
    hours = seconds * data["machine"]["cpus"] / 3600
    end = data.get("deleted", time.time())
    date = datetime.fromtimestamp(end, UTC)
    storage = (
        data["machine"]["storage_in_bytes"]
        / 1e9
        * (end - data.get("created", end - seconds))
        / (3600 * 24 * monthrange(date.year, date.month)[1])
    )
    result = {
        "platform": jobs[0]["platform"],
        "jobs": jobs,
        "rows": [],
        "errors": [],
        "comparisons": [],
        "prepare_seconds": round(
            sum(j["prepare_seconds"] for j in jobs if "prepare_seconds" in j), 2
        ),
        "total_seconds": round(seconds, 1),
        "quota": f"Estimated {hours:.3f} core-hours ({hours / 120:.2%} of 120 free core-hours). Includes setup and shutdown. Full disk capacity over the session would consume {storage:.4f} GB-month. Billing data may lag.",
        "billing": {k: data.get(k) for k in ["before", "after", "deleted"]},
    }
    before, after = data.get("before"), data.get("after")
    if before and after and before["period"] == after["period"] and after["items"]:
        compute, disk, net = [
            y - x
            for x, y in zip(billing_totals(before), billing_totals(after), strict=True)
        ]
        result["quota"] += (
            f" GitHub account change at download: {compute:.4f} core-hours, {disk:.6f} GB-month, USD {net:.4f} net."
        )
    for i, j in enumerate(jobs, 1):
        for row in j["rows"]:
            result["rows"].append(
                dict(row, build=str(i) + " / " + row.get("build", "setup"))
            )
        result["errors"].extend(j["errors"])
        result["comparisons"].extend(j.get("comparisons", []))
    for job in data["jobs"]:
        if not (directory / job / "output/results.json").exists():
            result["errors"].append(
                "No measurements for " + job + " (see archived log)"
            )
    summary.write(directory, result)
    print(directory / "report.html")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument(
        "action",
        choices=[
            "start",
            "run",
            "compare",
            "status",
            "logs",
            "collect",
            "stop",
            "finish",
            "plan",
            "report",
        ],
    )
    p.add_argument("--series")
    p.add_argument("--project", action="append")
    p.add_argument("--language")
    p.add_argument("--module", action="append")
    p.add_argument("--changed", action="store_true")
    p.add_argument("--baseline", default="main")
    p.add_argument("--candidate", default="worktree")
    p.add_argument("--modes", default="syntax,indexed,graphify")
    p.add_argument(
        "--minutes", type=int, choices=range(5, 61), metavar="5..60", default=45
    )
    p.add_argument("--trials", type=int, choices=range(1, 11), default=1)
    p.add_argument("--free-only", action="store_true")
    p.add_argument("--background", action="store_true")
    p.add_argument("--finish", action="store_true")
    args = p.parse_args()
    if args.action == "report":
        if args.series and not re.fullmatch(r"cg-[0-9a-f]{16}", args.series):
            raise ValueError("Series ID")
        report(
            STORE / args.series
            if args.series
            else max(STORE.glob("cg-*"), key=lambda d: d.stat().st_mtime)
        )
        return
    if args.background and args.finish:
        p.error("Choose --background or --finish")
    if len(set(args.modes.split(","))) != len(args.modes.split(",")):
        p.error("Repeated mode")
    if args.finish and args.action not in {"run", "compare"}:
        p.error("Use --finish only with run or compare")
    if not set(args.modes.split(",")) <= {
        "graphify",
        "indexed",
        "syntax",
        "dynamic",
        "watch",
        "native",
    }:
        p.error("Invalid mode")
    if args.action == "plan":
        print(json.dumps(select(args), indent=2))
        return
    STORE.mkdir(parents=True, exist_ok=True)
    lock = (STORE / "lock").open("a")
    # Keep exclusive ownership until foreground collection and cleanup finish.
    if args.action not in ("status", "logs"):
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    if args.action in ("status", "stop", "finish", "collect", "logs"):
        if not STATE.exists():
            print("No active series")
            return
        s = json.loads(STATE.read_text())
        state = verify(s)
        if args.action == "status":
            print(s["name"], state, round(elapsed(s)), s["jobs"])
            if state == "Available" and s["jobs"]:
                latest = s["jobs"][-1]
                print(
                    remote(
                        s,
                        f"cd {latest}; if test -f output/done; then echo Complete; elif kill -0 $(cat pid) 2>/dev/null; then echo Running; else echo Interrupted; fi; tail -2 output/run.log",
                    )
                )
        elif args.action == "finish":
            finish(s)
        elif args.action == "stop":
            stop(s)
        elif state != "Available":
            raise RuntimeError("Resume first")
        elif not s["jobs"]:
            print("No jobs yet")
        elif args.action == "logs":
            print(remote(s, "tail -35 " + s["jobs"][-1] + "/output/run.log"))
        else:
            collect(s, s["jobs"][-1])
        return
    with tempfile.TemporaryDirectory() as directory:
        config = bundle(args, Path(directory))
        if args.action == "start":
            config["modes"] = []
            save(Path(directory) / "config.json", config)
        s = start(args)
        try:
            if s["jobs"]:
                collect(s, s["jobs"][-1])
            limit = int(s["limit"] - elapsed(s) - 60)
            if limit < 60:
                raise TimeoutError("Reserve time to retrieve results")
            job = "job-" + secrets.token_hex(5)
            transfer(s, job, Path(directory), limit)
            s["jobs"].append(job)
            save(STATE, s)
        except BusyError:
            raise
        except BaseException:
            stop(s)
            raise
    if args.background:
        return
    try:
        watch(s, job)
    except BaseException:
        if args.finish and verified(STORE / s["series"] / job):
            finish(s)
        else:
            stop(s)
        raise
    if args.finish:
        finish(s)


if __name__ == "__main__":
    os.umask(0o077)
    main()
