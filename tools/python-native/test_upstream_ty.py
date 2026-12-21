import json
import subprocess
import tempfile
import unittest
from pathlib import Path

import upstream


class TyRelease(unittest.TestCase):
    def test_tag_and_checkout_are_required(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.assertRaises(ValueError):
                upstream.release("main", root, root)
            subprocess.run(["git", "init", "-q", root], check=True)
            for i in range(2):
                upstream.git(
                    root,
                    "-c",
                    "user.name=Tests",
                    "-c",
                    "user.email=test@example.org",
                    "commit",
                    "--allow-empty",
                    "-m",
                    str(i),
                )
            upstream.git(root, "tag", "1.0.0", "HEAD~")
            with self.assertRaisesRegex(ValueError, "tag"):
                upstream.release("1.0.0", root, root)

    def test_checksums_and_submodule_are_required(self):
        pin = json.loads(upstream.PIN.read_text())
        for field in ("revision", "submodule", "sha256", "tree", "mod_sha256"):
            with self.subTest(field=field), self.assertRaises(ValueError):
                upstream.validate(pin, {**pin, field: "invalid"})

    def test_stage_preserves_existing_output(self):
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(FileExistsError):
            upstream.stage("1.0.0", Path(tmp), None, {})
