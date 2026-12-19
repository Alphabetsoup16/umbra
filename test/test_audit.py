import json
from pathlib import Path
import runpy
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from unittest.mock import Mock, patch

audit=runpy.run_path("resources/audit.py")
api=audit["api"]
pin=("npm","example","1.0.0")
sha="a"*64


class Audit(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root=Path(tmp.name).resolve()
        self.http=Mock(return_value=b"{}")

    def query(self,digest=sha,online=True,force=False):
        return api["lookup"](pin,digest,folder=self.root,request=self.http,online=online,force=force)

    def test_age_hash_and_offline(self):
        with patch("time.time",return_value=100000) as clock:
            self.query("")
            self.assertIsNone(self.query(online=False)["ids"])
            self.query()
            self.assertIsNone(self.query("b"*64,False)["ids"])
            clock.return_value+=86399
            self.assertEqual(self.query(online=False)["ids"],[])
            clock.return_value+=1
            self.assertIsNone(self.query(online=False)["ids"])
            clock.return_value=99999
            self.assertIsNone(self.query(online=False)["ids"])
            self.assertEqual(self.http.call_count,2)

    def test_concurrent(self):
        with ThreadPoolExecutor(5) as pool:
            self.assertEqual([r["ids"] for r in pool.map(lambda _:self.query(),range(12))],[[]]*12)
        self.http.assert_called_once_with("api.osv.dev","/v1/query",query=dict(
            package=dict(name="example",ecosystem="npm"),version="1.0.0"))

    def test_revoke(self):
        self.query()
        self.http.return_value=b'{"vulns":[{"id":"MAL-2026-123"}]}'
        self.query(force=True)
        self.assertIn("Malicious",api["describe"](self.query("b"*64,False)))

    def test_fail_closed(self):
        for value in [b'{"next_page_token":"x"}',b'{"vulns":[{}]}',b'null',b'{"vulns":[]}',b'invalid']:
            self.http.return_value=b"{}"
            self.query()
            self.http.return_value=value
            self.assertRaises(ValueError,self.query,force=True)
            self.assertIsNone(self.query(online=False)["ids"])

    def test_kev(self):
        advisory=b'{"vulns":[{"id":"GHSA-test","aliases":["CVE-2026-12345"]}]}'
        self.http.side_effect=[advisory,OSError(),advisory,
            b'{"count":1,"vulnerabilities":[{"cveID":"CVE-2026-12345"}]}']
        self.assertEqual(self.query()["ids"],["GHSA-test"])
        self.assertIn("CVE-2026-12345",api["describe"](self.query(force=True)))
        self.assertEqual(self.http.call_args.args[0],"www.cisa.gov")
        self.assertNotIn("query",self.http.call_args.kwargs)

    def test_inventory(self):
        (self.root/"requirements.txt").write_text("My_tool == 1.0 # pinned\nother>=2")
        (self.root/"package-lock.json").write_text(json.dumps(dict(lockfileVersion=3,
            packages={"node_modules/example":{"version":"1.0.0"}})))
        mod=self.root/"go.mod"
        mod.write_text("require (\n a.b/c v1.0.0 // indirect\n)\nrequire a.b/d v2.0.1")
        rows,gaps=audit["inventory"](self.root)
        self.assertEqual((rows,gaps),([("Go","a.b/c","1.0.0"),("Go","a.b/d","2.0.1"),
            ("PyPI","my-tool","1.0"),pin],1))
        mod.write_text("require a.b/c v1.0.0\nreplace a.b/c => ../private")
        self.assertEqual(audit["inventory"](self.root)[1],2)
        mod.unlink()
        mod.symlink_to("requirements.txt")
        self.assertRaises(OSError,audit["inventory"],self.root)

    def test_batch_cannot_authorize(self):
        now=int(api["time"].time())
        api["save_inventory"]({pin:[]},now,self.root)
        self.assertEqual(self.query("",False)["ids"],[])
        self.assertIsNone(self.query(online=False)["ids"])
        self.query()
        api["save_inventory"]({pin:["MAL-test"]},now,self.root)
        self.assertEqual(self.query(online=False)["ids"],["MAL-test"])
        self.assertEqual(self.query(force=True)["ids"],["MAL-test"])
        self.assertNotIn("example",(self.root/"inventory.json").read_text())

    def test_corruption(self):
        self.query()
        path=next(self.root.glob("*.json"))
        path.write_text('{"ids":[]}')
        self.assertIsNone(self.query(online=False)["ids"])
        path.unlink()
        path.symlink_to(".lock")
        self.assertRaises(OSError,self.query)


if __name__=="__main__":
    unittest.main()
