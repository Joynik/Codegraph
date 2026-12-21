"""Shared, language-independent Native source and build checks."""

import hashlib
import json
import os
import shutil
import subprocess
import tarfile
import tempfile
from pathlib import Path


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def tree(root):
    """Hash file contents, executable bits and link targets without following links."""
    result = {}
    for p in root.rglob("*"):
        if p.is_symlink():
            value = "link:" + os.readlink(p)
        elif p.is_file():
            with p.open("rb") as f:
                value = (
                    "x:" if p.stat().st_mode & 0o111 else "f:"
                ) + hashlib.file_digest(f, "sha256").hexdigest()
        else:
            continue
        result[p.relative_to(root).as_posix()] = value
    return result


def digest(root):
    require(root.is_dir(), "missing source tree")
    data = json.dumps(tree(root), sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(data.encode()).hexdigest()


def export(repo, ref, dest):
    with tempfile.TemporaryFile() as archive:
        subprocess.run(
            ["git", "archive", "--format=tar", ref],
            cwd=repo,
            stdout=archive,
            check=True,
        )
        archive.seek(0)
        with tarfile.open(fileobj=archive) as src:
            src.extractall(dest, filter="data")


def verify_branch(repo, language, relative, role, root):
    ref = f"module/{language}/native/{role}:{relative}"
    with tempfile.TemporaryDirectory() as tmp:
        export(repo, ref, tmp)
        require(tree(root) == tree(Path(tmp)), f"{role} differs from pinned sources")


def apply(source, patches, *, required=True):
    series = sorted(patches.glob("*.patch"))
    require(series or not required, "missing patch series")
    # Do not let git apply discover a parent checkout and silently skip paths.
    env = dict(os.environ, GIT_CEILING_DIRECTORIES=str(source.resolve().parent))
    for name in ("GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"):
        env.pop(name, None)
    for patch in series:
        for flags in (["--check"], []):
            subprocess.run(
                ["git", "apply", "-p0", *flags, patch.resolve()],
                cwd=source,
                check=True,
                env=env,
            )


def stage_adapter(here, dest):
    new = dest / "tools" / here.name
    for src, target in [
        (here, new),
        (here.parent / "native", dest / "tools/native"),
        (here.parents[1] / "crates/api", dest / "crates/api"),
    ]:
        shutil.copytree(
            src,
            target,
            symlinks=True,
            ignore=shutil.ignore_patterns(
                "upstream", "target", ".git", "__pycache__", ".ruff_cache"
            ),
        )
    return new


def build_worker(folder, executable, output):
    env = dict(
        os.environ,
        CARGO_TARGET_DIR=str(folder / "target"),
        CARGO_BUILD_BUILD_DIR=str(folder / "target/build-cache"),
    )
    for action in ("build", "test"):
        subprocess.run(
            ["cargo", action, "--locked", "--offline", "--release"],
            env=env,
            cwd=folder,
            check=True,
        )
    shutil.copy2(folder / "target/release" / executable, output)
