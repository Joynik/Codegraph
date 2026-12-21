"""Resolve a ty release through its own Git tag and official source submodule."""

import argparse
import json
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "native"))
import native_update as native

TY = "https://github.com/astral-sh/ty.git"
SOURCE = HERE.parent / "ty-source"
PIN = HERE / "upstream.json"
VENDOR = "tools/ty-upstream"


def git(repo, *args):
    return subprocess.check_output(["git", "-C", repo, *args], text=True).strip()


def release(version, repo, tmp):
    native.require(
        re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version), "expected a ty release tag"
    )
    if repo is None:
        repo = tmp / "ty"
        subprocess.run(
            [
                "git",
                "clone",
                "--quiet",
                "--depth=1",
                "--no-recurse-submodules",
                "--branch",
                version,
                TY,
                repo,
            ],
            check=True,
        )
    tag = f"refs/tags/{version}^{{commit}}"
    revision = git(repo, "rev-parse", "--verify", tag)
    native.require(
        git(repo, "rev-parse", "HEAD") == revision, "checkout does not match ty tag"
    )
    mode, kind, sub, path = git(repo, "ls-tree", revision, "--", "ruff").split()
    native.require(
        (mode, kind, path) == ("160000", "commit", "ruff"),
        "expected ty source submodule",
    )
    url = git(
        repo,
        "config",
        "--blob",
        revision + ":.gitmodules",
        "--get",
        "submodule.ruff.url",
    )
    native.require(
        url.removesuffix(".git") == "https://github.com/astral-sh/ruff",
        "unexpected submodule origin",
    )
    if repo == tmp / "ty":
        git(repo, "submodule", "update", "--init", "--depth", "1", "--", "ruff")
    source = repo / path
    native.require(
        git(source, "rev-parse", "HEAD") == sub, "submodule revision mismatch"
    )
    return source, {
        "version": version,
        "revision": revision,
        "submodule": sub,
        "tree": git(source, "rev-parse", "HEAD^{tree}"),
    }


def validate(expected, actual):
    native.require(expected == actual, "ty release, source or patch checksum mismatch")


def patch(root, folder):
    native.apply(root, folder / "patches", required=False)
    return native.digest(root)


def prepare(pin, repo):
    native.require(
        not SOURCE.exists() and not SOURCE.is_symlink(),
        "existing source tree preserved",
    )
    with tempfile.TemporaryDirectory(dir=HERE.parent) as d:
        tmp = Path(d)
        source, actual = release(pin["version"], repo, tmp)
        out = tmp / "sources"
        native.export(source, actual["submodule"], out)
        actual["sha256"] = native.digest(out)
        actual["mod_sha256"] = patch(out, HERE)
        validate(pin, actual)
        native.require(
            not SOURCE.exists() and not SOURCE.is_symlink(),
            "existing source tree preserved",
        )
        out.rename(SOURCE)


def verify(pin):
    with tempfile.TemporaryDirectory() as d:
        root = Path(d)
        native.export(HERE.parents[1], f"module/python/native/original:{VENDOR}", root)
        native.require(
            git(HERE, "rev-parse", f"module/python/native/original:{VENDOR}")
            == pin["tree"],
            "original tree mismatch",
        )
        native.require(
            native.digest(root) == pin["sha256"], "original checksum mismatch"
        )
        native.require(patch(root, HERE) == pin["mod_sha256"], "mod checksum mismatch")
        native.verify_branch(HERE.parents[1], "python", VENDOR, "mod", root)
        if SOURCE.exists():
            native.require(
                native.digest(SOURCE) == pin["mod_sha256"], "local source drift"
            )


def stage(version, dest, repo, previous):
    native.require(
        not dest.is_relative_to(HERE.parents[1]), "stage outside the checkout"
    )
    dest.mkdir(parents=True, exist_ok=False)
    folder = native.stage_adapter(HERE, dest)
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        source, pin = release(version, repo, Path(tmp))
        native.export(source, pin["submodule"], dest / "original")
    root = folder.parent / SOURCE.name
    shutil.copytree(dest / "original", root, symlinks=True)
    pin["sha256"] = native.digest(root)
    same = version == previous["version"]
    if same:
        native.require(
            pin["revision"] == previous["revision"]
            and pin["sha256"] == previous["sha256"],
            "release changed",
        )
    subprocess.run(
        [
            "cargo",
            "fetch",
            *(["--offline"] if repo else []),
            *(["--locked"] if same else []),
            "--target",
            host(),
        ],
        cwd=folder,
        check=True,
    )
    binary = "codegraph-native-python"
    native.build_worker(folder, binary, dest / "original-worker")
    pin["mod_sha256"] = patch(root, folder)
    if same:
        # Only staging may propose a new patch digest for an unchanged release.
        validate({**previous, "mod_sha256": pin["mod_sha256"]}, pin)
    (folder / PIN.name).write_text(json.dumps(pin, indent=2) + "\n")
    if pin["mod_sha256"] == pin["sha256"]:
        shutil.copy2(dest / "original-worker", dest / "mod-worker")
    else:
        native.build_worker(folder, binary, dest / "mod-worker")


def host():
    return next(
        line.split()[1]
        for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines()
        if line.startswith("host:")
    )


def main():
    p = argparse.ArgumentParser(description=__doc__)
    commands = p.add_subparsers(dest="action", required=True)
    commands.add_parser("verify")
    candidate = commands.add_parser("stage")
    candidate.add_argument("version")
    candidate.add_argument("destination", type=Path)
    for cmd in [candidate, commands.add_parser("prepare")]:
        src = cmd.add_mutually_exclusive_group(required=True)
        src.add_argument("--fetch", action="store_true")
        src.add_argument(
            "--checkout",
            type=Path,
            help="Local ty checkout with its initialized submodule",
        )
    args = p.parse_args()
    pin = json.loads(PIN.read_text())
    if args.action == "verify":
        verify(pin)
    elif args.action == "stage":
        stage(args.version, args.destination.resolve(), args.checkout, pin)
    else:
        prepare(pin, args.checkout)


if __name__ == "__main__":
    main()
