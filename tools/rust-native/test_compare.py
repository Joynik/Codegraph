import tempfile
import unittest
from pathlib import Path

from compare import compare


class Graph(unittest.TestCase):
    def test_retargeted_site_with_same_pairs_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            a = Path(tmp) / "a"
            b = Path(tmp) / "b"
            data = (
                '["file",0,"a.rs"]\n["def",[0,1,1]]\n["def",[0,2,1]]\n["def",[0,3,1]]\n'
            )
            x = '["site",[0,1,1],[0,4,1],[0,2,1]]\n'
            y = '["site",[0,1,1],[0,5,1],[0,3,1]]\n'
            a.write_text(data + x + y)
            b.write_text(data + x.replace("4,1", "5,1") + y.replace("5,1", "4,1"))
            self.assertFalse(compare(a, b))
