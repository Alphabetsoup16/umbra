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

    def test_batch_requires_ordered_complete_blobs(self):
        entries = [("one", ("100644", "aaa")), ("two", ("100755", "bbb"))]
        first, second = b"aaa blob 4\na\nb\n\n", b"bbb blob 0\n\n"
        with patch.object(r, "git", return_value=first + second) as git:
            self.assertEqual(list(r.blobs(entries)), [
                ("one", "100644", b"a\nb\n"), ("two", "100755", b"")])
            git.assert_called_once_with("cat-file", "--batch", input=b"aaa\nbbb\n")
        for response in (second + first, first[:-1], first + second + first,
                         first + b"bbb missing\n", first + b"bbb tree 0\n\n"):
            with patch.object(r, "git", return_value=response), self.assertRaises(SystemExit):
                list(r.blobs(entries))

    def test_both_hermes_plugins_must_match_once(self):
        files = {"Cargo.toml": b'[package]\nname="demo"\nversion="1.0.0"',
                 "Cargo.lock": b'[[package]]\nname="demo"\nversion="1.0.0"'}
        for name in ("package.json", "integrations/antigravity/plugin.json", "plugins/umbra/plugin.json"):
            files[name] = b'{"version":"1.0.0"}'
        paths = ["integrations/hermes/" + plugin + "/plugin.yaml" for plugin in ("hermes-umbra", "umbra")]
        files.update(dict.fromkeys(paths, b"version: 1.0.0"))
        for path in paths:
            for value in (b"version: 1.0.1", b"version: 1.0.0\nversion: 0.1.0"):
                with self.assertRaisesRegex(SystemExit, "version mismatch"):
                    r.version({**files, path: value})

    def test_changed_weights_and_adapter_fail(self):
        for path in (r.WEIGHTS, r.ADAPTER):
            with self.assertRaises(SystemExit):
                r.inspect(path, b"substituted model")

    def run(self, result=None):
        with patch.object(r, "MANIFEST", r.manifest(["README.md", r.ADAPTER, r.WEIGHTS])):
            return super().run(result)


if __name__ == "__main__":
    unittest.main()
