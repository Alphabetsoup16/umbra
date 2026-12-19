"""Exercise the public input layout without reading a checkout or any model data."""
from pathlib import Path
import sys
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release as r


class Distribution(unittest.TestCase):
    def setUp(self):
        self.tree = {r.ADAPTER: "approved", r.WEIGHTS: "baseline", "README.md": "text"}

    def test_expected_layout(self):
        self.assertEqual(r.distribution(self.tree), self.tree)

    def test_missing_or_unreviewed_inputs_fail(self):
        for path in self.tree:
            with self.subTest(path=path), self.assertRaises(SystemExit):
                r.distribution({k: v for k, v in self.tree.items() if k != path})
        with self.assertRaises(SystemExit):
            r.distribution({**self.tree, "unreviewed.py": "unexpected"})

    def test_changed_weights_and_adapter_fail(self):
        for path in (r.WEIGHTS, r.ADAPTER):
            with self.assertRaises(SystemExit):
                r.inspect(path, b"substituted model")

    def run(self, result=None):
        with patch.object(r, "MANIFEST", r.manifest(["README.md", r.ADAPTER, r.WEIGHTS])):
            return super().run(result)


if __name__ == "__main__":
    unittest.main()
