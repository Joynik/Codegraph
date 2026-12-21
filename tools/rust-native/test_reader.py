import tempfile
import unittest
from pathlib import Path

from reader import build, query


class Snapshot(unittest.TestCase):
    def test_zero_calls_requires_complete_metrics(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = Path(tmp)
            (job / "metrics.json").write_text('["run",0]')
            (job / "edges.jsonl").write_text('["file",0,"a.rs"]\n["def",[0,1,3]]\n')
            (job / "log").write_text("queries=0 hits=0")
            build(job)
            self.assertEqual(query(job, "callees", "a.rs", 1, 3), [])
            (job / "log").write_text("")
            with self.assertRaises(ValueError):
                build(job)

    def test_snapshot(self):
        with tempfile.TemporaryDirectory() as tmp:
            job = Path(tmp)
            (job / "metrics.json").write_text('["run",0]')
            (job / "log").write_text("queries=1 hits=1")
            edges = job / "edges.jsonl"
            edges.write_text(
                '["file",0,"a.rs"]\n["file",1,"b.rs"]\n["def",[0,1,3]]\n["def",[1,2,4]]\n["site",[0,1,3],[0,4,5],[1,2,4]]\n'
            )
            build(job)
            self.assertEqual(
                query(job, "callees", "a.rs", 1, 3), [("b.rs", 2, 4, 4, 5)]
            )
            self.assertEqual(
                query(job, "callers", "b.rs", 2, 4), [("a.rs", 1, 3, 4, 5)]
            )
            self.assertEqual(query(job, "callers", "a.rs", 1, 3), [])
            edges.write_text("")
            with self.assertRaises(ValueError):
                build(job)
            self.assertEqual(
                query(job, "callers", "b.rs", 2, 4), [("a.rs", 1, 3, 4, 5)]
            )


if __name__ == "__main__":
    unittest.main()
