"""Stage a verified rust-analyzer import without mutating any Git branch."""

import argparse
import hashlib
import io
import json
import os
import re
import shutil
import subprocess
import tarfile
import tempfile
import tomllib
from pathlib import Path

HERE = Path(__file__).resolve().parent
KEYS = ("hir", "hir_def", "hir_ty")
REL = Path("tools/rust-native/upstream")
PREFIX = "module/rust/native/"


def run(*cmd, cwd=HERE):
    env = os.environ.copy()
    if cmd[0] == "cargo":
        # Do not reuse a previous candidate or replace an installed binary.
        env.update(
            CARGO_TARGET_DIR=str(cwd / "target"),
            CARGO_BUILD_BUILD_DIR=str(cwd / "target/build-cache"),
        )
    subprocess.run(cmd, cwd=cwd, check=True, env=env)


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def packages(lock):
    return tomllib.loads(lock.read_text())["package"]


def validate(root, pin):
    deps = packages(root / "Cargo.lock")
    ra = [p for p in deps if p["name"].startswith("ra_ap_")]
    require(
        {p["version"] for p in ra} == {pin["version"]}, "mixed rust-analyzer versions"
    )
    require(
        {p["version"] for p in deps if p["name"] == "salsa"} == {pin["salsa"]},
        "Salsa drift",
    )
    require(
        {p["name"][6:] for p in ra if "source" not in p} == set(KEYS),
        "unexpected overrides",
    )


def unpack(dest, pin):
    cache = (
        Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")) / "registry/cache"
    )
    versions = set()
    for key in KEYS:
        stem = f"ra_ap_{key}-{pin['version']}"
        archives = list(cache.glob("*/" + stem + ".crate"))
        require(archives, f"missing cached {stem}, fetch the pinned sources first")
        archive = next(
            (
                p
                for p in archives
                if hashlib.sha256(p.read_bytes()).hexdigest() == pin["sha256"][key]
            ),
            None,
        )
        require(archive is not None, f"checksum mismatch for {stem}")
        with tarfile.open(archive) as src:
            for member in src:
                require(
                    member.isfile() and Path(member.name).parts[0] == stem,
                    "invalid archive member",
                )
                src.extract(member, dest, filter="data")
        folder = dest / key
        (dest / stem).rename(folder)
        meta = json.loads((folder / ".cargo_vcs_info.json").read_text())
        versions.add(meta["git"]["sha1"])
    require(len(versions) == 1, "mixed upstream commits")
    revision = versions.pop()
    require(pin.get("revision", revision) == revision, "unexpected upstream commit")
    pin["revision"] = revision


def apply(source, patches):
    series = sorted(patches.glob("*.patch"))
    require(series, "missing patch series")
    for patch in series:
        for flags in (["--check"], []):
            run("git", "apply", "-p0", *flags, patch.resolve(), cwd=source)


def tree(root):
    return {
        p.relative_to(root).as_posix(): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in root.rglob("*")
        if p.is_file()
    }


def check_branch(root, branch):
    ref = PREFIX + branch + ":" + REL.as_posix()
    # Read the committed tree even when the worktree contains unrelated edits.
    with tempfile.TemporaryDirectory() as tmp:
        raw = subprocess.check_output(["git", "archive", ref], cwd=HERE.parents[1])

        with tarfile.open(fileobj=io.BytesIO(raw)) as archive:
            archive.extractall(tmp, filter="data")
        require(tree(root) == tree(Path(tmp)), f"{branch} differs from pinned sources")


def prepare(pin, branches=False):
    validate(HERE, pin)
    with tempfile.TemporaryDirectory(dir=HERE) as tmp:
        stage = Path(tmp) / "sources"
        stage.mkdir()
        unpack(stage, pin)
        if branches:
            check_branch(stage, "original")
        apply(stage, HERE / "patches")
        if branches:
            check_branch(stage, "mod")
        target = HERE / "upstream"
        if target.exists():
            require(
                tree(stage) == tree(target),
                "local sources changed, keep them and stage in a fresh directory",
            )
        else:
            stage.rename(target)


def host():
    return next(
        line.split()[1]
        for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
        if line.startswith("host:")
    )


def resolve(version, root, online):
    # Resolve only the explicitly requested release. Cargo verifies registry checksums.
    (root / "src").mkdir(parents=True)
    (root / "src/lib.rs").touch()
    (root / "Cargo.toml").write_text(
        '[package]\nname="native-source"\nversion="0.0.0"\nedition="2024"\n[workspace]\n[dependencies]\n'
        + "".join(f'ra_ap_{k}="={version}"\n' for k in KEYS)
    )
    run(
        "cargo",
        "fetch",
        "--target",
        host(),
        *([] if online else ["--offline"]),
        cwd=root,
    )
    pkgs = packages(root / "Cargo.lock")
    hashes = {
        p["name"][6:]: p["checksum"]
        for p in pkgs
        if p["name"] in {"ra_ap_" + k for k in KEYS} and p["version"] == version
    }
    require(set(hashes) == set(KEYS), "incomplete registry resolution")
    return hashes


def candidate(dest, old, version, online):
    require(re.fullmatch(r"0\.0\.[0-9]+", version), "expected an exact ra_ap release")
    dest.mkdir(parents=True, exist_ok=False)
    hashes = (
        resolve(version, dest / "registry", online)
        if online or version != old["version"]
        else old["sha256"]
    )
    pin = {
        "version": version,
        "mod": version + "-cg.1",
        "sha256": hashes,
        "rust": subprocess.check_output(["rustc", "--version"], text=True).split()[1],
    }
    if version == old["version"]:
        require(hashes == old["sha256"], "registry checksums changed")
        pin.update(revision=old["revision"], mod=old["mod"])
    original = dest / "original"
    original.mkdir()
    unpack(original, pin)
    new = dest / REL.parent
    shutil.copytree(
        HERE,
        new,
        ignore=shutil.ignore_patterns(
            "upstream", "target", ".git", "__pycache__", ".ruff_cache"
        ),
    )
    shutil.copytree(HERE.parents[1] / "crates/api", dest / "crates/api")
    shutil.copytree(original, new / "upstream")
    manifest = new / "Cargo.toml"
    manifest.write_text(
        manifest.read_text().replace('"=' + old["version"] + '"', '"=' + version + '"')
    )

    cmd = ["cargo", "fetch", "--target", host()]
    if not online:
        cmd.append("--offline")
    if version == old["version"]:
        cmd.append("--locked")
    run(*cmd, cwd=new)
    salsa = {p["version"] for p in packages(new / "Cargo.lock") if p["name"] == "salsa"}
    require(len(salsa) == 1, "review Salsa versions")
    pin["salsa"] = salsa.pop()
    validate(new, pin)
    (new / "upstream.json").write_text(json.dumps(pin, indent=2) + "\n")
    run("cargo", "build", "--locked", "--offline", "--release", cwd=new)
    # Exercise the same adapter on pristine packages first.
    run("cargo", "test", "--locked", "--offline", "--release", cwd=new)
    shutil.copy2(
        new / "target/release/codegraph-native", dest / "codegraph-native-original"
    )
    apply(new / "upstream", new / "patches")
    run("cargo", "build", "--locked", "--offline", "--release", cwd=new)
    run("cargo", "test", "--locked", "--offline", "--release", cwd=new)
    run("python3", "-m", "unittest", "discover", cwd=new)
    shutil.copy2(new / "target/release/codegraph-native", dest / "codegraph-native-mod")
    print("Candidate ready for review", new)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    sub.add_parser("prepare").add_argument("--fetch", action="store_true")
    sub.add_parser("verify")
    stage = sub.add_parser("stage")
    stage.add_argument("version")
    stage.add_argument("destination", type=Path)
    stage.add_argument("--fetch", action="store_true")
    args = parser.parse_args()
    pin = json.loads((HERE / "upstream.json").read_text())
    if args.action == "stage":
        dest = args.destination.resolve()
        require(not dest.is_relative_to(HERE), "stage outside the adapter")
        candidate(dest, pin, args.version, args.fetch)
    else:
        if args.action == "prepare" and args.fetch:
            with tempfile.TemporaryDirectory() as tmp:
                hashes = resolve(pin["version"], Path(tmp), True)
                require(hashes == pin["sha256"], "registry differs from pinned sources")
        prepare(pin, args.action == "verify")
        print("Verified", pin["mod"], pin["revision"])


if __name__ == "__main__":
    main()
