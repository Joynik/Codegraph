import subprocess
import tempfile
import unittest
from pathlib import Path

from compare import compare, graph
from native_update import apply, digest


class UpdateTests(unittest.TestCase):
    def test_patch_order_and_link_hash(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp)
            root = d / "src"
            root.mkdir()
            f = root / "file"
            f.write_text("a\n")
            (root / "link").symlink_to("file")
            initial = digest(root)
            for i, a, b in [(2, "b", "c"), (1, "a", "b")]:
                (d / f"{i}.patch").write_text(
                    f"--- file\n+++ file\n@@ -1 +1 @@\n-{a}\n+{b}\n"
                )
            apply(root, d)
            self.assertEqual(f.read_text(), "c\n")
            self.assertNotEqual(initial, digest(root))
            with self.assertRaises(subprocess.CalledProcessError):
                apply(root, d)

    def test_same_pair_different_confidence(self):
        a, b, c = [0, 1, 1], [0, 2, 1], [0, 3, 1]
        ws = {
            "files": ["src"],
            "definitions": [{"at": a}, {"at": c}],
            "sites": [[a, b, c]],
        }

        def read():
            return graph({"workspaces": [ws]})

        first = read()
        ws["conditional"] = [b]
        delta = compare(first, read())
        self.assertEqual(delta["pairs"]["lost"], 0)
        self.assertEqual(delta["direct"]["lost"], 1)
        ws["callbacks"] = [b]
        self.assertEqual(len(read()["pairs"]), 0)
        ws["definitions"].pop()
        with self.assertRaises(ValueError):
            read()
