import json
import subprocess
import tempfile
import unittest
from pathlib import Path

import upstream


class Import(unittest.TestCase):
    def test_conflict_stops_before_applying_patch(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp)
            file = source / "hir/src/source_analyzer.rs"
            file.parent.mkdir(parents=True)
            file.write_text("changed upstream\n")
            with self.assertRaises(subprocess.CalledProcessError):
                upstream.apply(source, upstream.HERE / "patches")
            self.assertEqual(file.read_text(), "changed upstream\n")

    def test_mixed_versions(self):
        pin = json.loads((upstream.HERE / "upstream.json").read_text())
        pin["version"] = "0.0.0"
        with self.assertRaisesRegex(ValueError, "mixed"):
            upstream.validate(upstream.HERE, pin)

    def test_existing_candidate_is_preserved(self):
        with tempfile.TemporaryDirectory() as tmp, self.assertRaises(FileExistsError):
            upstream.candidate(Path(tmp), {}, "0.0.370", False)

    def test_bad_checksum(self):
        pin = json.loads((upstream.HERE / "upstream.json").read_text())
        pin["sha256"]["hir"] = "0" * 64
        with (
            tempfile.TemporaryDirectory() as tmp,
            self.assertRaisesRegex(ValueError, "checksum"),
        ):
            upstream.unpack(Path(tmp), pin)
