"""Exercise the public input layout without reading a checkout or any model data."""
from pathlib import Path
import sys
import os
import subprocess
import sqlite3
from contextlib import closing
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import release as r
import native
import bench


class Verification(unittest.TestCase):
    def test_release_budget(self):
        run = dict(binary_bytes=4<<20,ordinary_bytes=192<<10,store_bytes=10<<20,
                   samples=12,extra_files=0,stress={"control":{}},p95_ms=30,
                   context={"enabled":{"p95_ms":90}})
        self.assertTrue(bench.budget(run))
        for key in ("binary_bytes","ordinary_bytes","store_bytes"):
            with self.assertRaises(SystemExit):
                bench.budget({**run,key:run[key]+1})
        self.assertFalse(bench.budget(dict(run,p95_ms=31)))
        self.assertFalse(bench.budget(dict(run,context={"enabled":{"p95_ms":91}})))
        with self.assertRaises(ValueError):
            bench.budget(dict(run,stress={}))

    def test_overlay_requires_exact_review(self):
        public={b"core":b"one",b"extension":b"stub"}
        peer={**public,b"extension":b"model"}
        approved={r.hashlib.sha256(b"extension\0stub\0model").hexdigest()}
        r.check_overlay(public,peer,approved)
        r.check_overlay(public,public,approved)
        for drift in ({**peer,b"extension":b"new"},{**peer,b"private":b"new"},{b"core":b"one"}):
            with patch("sys.stderr"),self.assertRaises(SystemExit):
                r.check_overlay(public,drift,approved)

    def test_candidate_required(self):
        for value in ("","relative"):
            result=subprocess.run(["node","test/isolated-git.mjs"],cwd=native.ROOT,
                env={"PATH":os.environ["PATH"],"UMBRA_TEST_CLI":value},capture_output=True)
            self.assertNotEqual(result.returncode,0)
            self.assertIn(b"UMBRA_TEST_CLI",result.stderr)

    def test_launcher_faults(self):
        def run(path, *args, **kwargs):
            error = {("status","--bad-flag"): b"--bad-flag", ("unknown",): b'Unknown command "unknown"'}.get(args)
            result = subprocess.CompletedProcess(args, 2 if error else 0, b"", error or b"")
            if path == "launcher" and args == ("predict","--help"):
                setattr(result, field, value)
            return result

        for field, value in (("stdout", b"wrong"), ("stderr", b"wrong"), ("returncode", 1)):
            with self.subTest(field=field), self.assertRaisesRegex(RuntimeError, "predict --help"):
                native.compare_cli(run, "native", "launcher")

    def test_duplicate_replaces_missing_session(self):
        with closing(sqlite3.connect(":memory:")) as db:
            db.execute("CREATE TABLE episodes(project BLOB, scores TEXT)")
            db.executemany("INSERT INTO episodes VALUES(?,json_object('v3',json_object('session',?)))",
                           [(b"test", i) for i in bench.expected_sessions(b"test", "control", 5)])
            bench.verify_writes(db, 0, "control", 5)
            db.execute("UPDATE episodes SET scores=(SELECT scores FROM episodes WHERE rowid=1) WHERE rowid=5")
            with self.assertRaisesRegex(RuntimeError, "duplicate"):
                bench.verify_writes(db, 0, "control", 5)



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
        for name in ("package.json", "integrations/antigravity/plugin.json", "plugins/umbra/plugin.json",
                     "integrations/hermes/umbra/dashboard/manifest.json"):
            files[name] = b'{"version":"1.0.0"}'
        paths = ["integrations/hermes/" + plugin + "/plugin.yaml" for plugin in ("hermes-umbra", "umbra")]
        files.update(dict.fromkeys(paths, b"version: 1.0.0"))
        with self.assertRaisesRegex(SystemExit, "version mismatch"):
            r.version({**files, "integrations/hermes/umbra/dashboard/manifest.json": b'{"version":"0.0.1"}'})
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
