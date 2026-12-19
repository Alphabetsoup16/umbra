"""Offline policy and runner tests. Live probes require an explicit --live."""
import json
import os
from pathlib import Path
import runpy
import sys
import tempfile
import unittest
from unittest.mock import patch

base=Path(__file__).resolve().parent
if not (base/"flows.py").exists():
    base=base.parent/"integrations/hermes/hermes-umbra"
e=runpy.run_path(str(base/"execution.py"))
f=runpy.run_path(str(base/"flows.py"))
request=f["requested"]
live="--live" in sys.argv
if live:
    sys.argv.remove("--live")


class Checks(unittest.TestCase):
    def test_reviewed_container_version(self):
        from types import SimpleNamespace
        check=e["compatible_cli"]
        for version,expected in (("1.8.0",True),("1.8.01",False),("1.7.1",False),("1.9.0",False)):
            with self.subTest(version=version), patch.dict(check.__globals__,{
                "ctl":lambda *a,**kw: SimpleNamespace(stdout=f"container CLI version {version} (build: release)")
            }):
                self.assertEqual(check(), expected)
        with tempfile.TemporaryDirectory() as tmp, patch.dict(check.__globals__,{"compatible_cli":lambda:False}):
            with self.assertRaisesRegex(ValueError,"version changed"):
                e["run"](Path(tmp).resolve(),"python","print(1)")

    def test_approval_boundary(self):
        pin=dict(name="demo",version="1.0.0",sha256="f"*64)
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp).resolve()
            self.assertRaises(e["PackageError"],e["run"],root,"node","1",approved=pin)
            for field,value in [("name","pkg;false"),("name","../bad"),("version","1.0/other"),("sha256","x")]:
                self.assertRaises(ValueError,e["command"],"fixture","node",packages=[{**pin,field:value}])
            (root/"allow-test.json").write_bytes(b"[]")
            self.assertRaises(ValueError,e["approvals"],root)

    def test_selection(self):
        with tempfile.TemporaryDirectory() as tmp, patch("http.client.HTTPSConnection") as net:
            root=Path(tmp).resolve()
            for lang,src in [("python","import packaging_tools"),("node","require('decimal.js@next')"),
                             ("go",'import "github.com/google/uuid-extra"'),("python","print(42)")]:
                self.assertEqual(e["prepare"](root,lang,src),(src.encode(),[]))
            for lang,src in [("node","require('decimal.js')"),("node",'import D from "decimal.js"'),
                             ("python","from packaging.version import Version"),("go",'import "github.com/google/uuid"')]:
                self.assertRaises(e["PackageError"],e["run"],root,lang,src)
            net.assert_not_called()

    def test_registry_failures(self):
        with tempfile.TemporaryDirectory() as tmp, patch("http.client.HTTPSConnection") as net:
            root=Path(tmp).resolve()
            reply=net.return_value.getresponse.return_value.__enter__.return_value
            for status,body in [(302,b""),(404,b""),(200,b"bad"),(200,b"x"*262145)]:
                reply.status=status
                reply.read.return_value=body
                self.assertRaises(e["PackageError"],e["restore_packages"],root)
                self.assertFalse(list(root.iterdir()))
            self.assertEqual(net.call_count,4)
            self.assertEqual(reply.read.call_count,2)
            reply.read.assert_called_with(262145)

    def test_tamper(self):
        import hashlib
        with tempfile.TemporaryDirectory() as tmp, patch("http.client.HTTPSConnection") as net:
            root=Path(tmp).resolve()
            body=b"fixture"
            digest=hashlib.sha256(body).hexdigest()
            path=root/("pkg-"+digest)
            path.write_bytes(body)
            path.chmod(0o600)
            self.assertEqual(e["cached"](root,digest),body)
            path.chmod(0o644)
            self.assertRaises(ValueError,e["cached"],root,digest)
            path.chmod(0o600)
            target=root/"other"
            os.link(path,target)
            self.assertRaises(ValueError,e["cached"],root,digest)
            path.unlink()
            path.symlink_to(target)
            self.assertRaises(OSError,e["cached"],root,digest)
            path=root/("pkg-"+e["PACKAGES"]["python"][3])
            path.write_bytes(body)
            path.chmod(0o600)
            self.assertRaises(e["PackageError"],e["restore_packages"],root)
            self.assertRaises(e["PackageError"],e["run"],root,"python","import packaging")
            net.assert_not_called()

    @unittest.skipUnless(live,"explicit Apple Container integration with provisioned packages")
    def test_packages(self):
        import shutil
        with tempfile.TemporaryDirectory() as tmp, patch("http.client.HTTPSConnection") as net:
            root=Path(tmp).resolve()
            state=e["status"]()["status"]
            for entry in e["PACKAGES"].values():
                name="pkg-"+entry[3]
                shutil.copy(Path.home()/".hermes/lib/hermes_umbra"/name,root/name)
            e["restore_packages"](root)
            tests=[
                ("python",'from packaging.version import Version\nimport os\nassert os.getuid()==65534 and os.listdir("/sys/class/net")==["lo"]\nassert Version("1.10")>Version("1.9")\nprint("OK")'),
                ("node",'const D=require("decimal.js"); if(new D("0.1").plus("0.2").eq("0.3"))console.log("OK")'),
                ("node",'import D from "decimal.js"; console.log(new D(1).eq(1)?"OK":"bad")'),
                ("go",'package main\nimport ("fmt";"github.com/google/uuid")\nfunc main(){if uuid.Nil.String()=="00000000-0000-0000-0000-000000000000"{fmt.Println("OK")}}')]
            for lang,code in tests:
                row=e["run"](root,lang,code)
                self.assertEqual(row["status"],"completed",row)
                self.assertEqual(row["untrusted_output"].strip(),"OK")
                self.assertEqual(row["packages"][0]["sha256"],e["PACKAGES"][lang][3])
            for lang,code in [("python",'import unapproved_fixture'),("node",'require("decimal.js@latest")'),
                              ("go",'package main\nimport _ "example.invalid/fixture"\nfunc main(){}')]:
                row=e["run"](root,lang,code)
                self.assertEqual(row["status"],"failed",row)
                self.assertEqual(row["packages"],[])
            row=e["run"](root,"node",'console.log(require("fs").existsSync("/tmp/node_modules"))')
            self.assertEqual(row["untrusted_output"].strip(),"false")
            self.assertEqual(e["status"]()["status"],state)
            net.assert_not_called()

    def test_commands(self):
        for lang in e["IMAGES"]:
            cmd=e["command"]("fixture",lang)
            for key,value in (("--network","none"),("--user","65534:65534"),("--cap-drop","ALL"),("--cpus","2")):
                self.assertEqual(cmd[cmd.index(key)+1],value)
            self.assertTrue({"--read-only","--rm","--no-dns"}<=set(cmd))
            self.assertFalse({"--volume","--mount","--ssh","--publish","--env-file","--privileged","--virtualization"} & set(cmd))
            self.assertIn("docker.io/library/"+e["IMAGES"][lang],cmd)
            self.assertNotIn("SSH_AUTH_SOCK",e["ENV"])
    def test_closed_output_timeout(self):
        child=[sys.executable,"-ISB","-c","import os,time; os.close(1); os.close(2); time.sleep(5)"]
        self.assertEqual(e["stream"](child,b"x",0.5),("timeout",None,b""))

    def test_explicit_exclusions(self):
        for exclusion in ("no VM","no run","no containers","without tools","no compilation","static only"):
            with self.subTest(exclusion=exclusion):
                self.assertFalse(request("Run Python, "+exclusion))
                self.assertFalse(f["review_probe"]("Review Python, "+exclusion+"\ndef f(): pass"))

    def test_intent(self):
        self.assertEqual(request("Please run this Python example"),{"python"})
        self.assertEqual(request("Run the temporary demo.js"),{"node"})
        self.assertEqual(request("Compile Go locally"),{"go"})
        for text in ["don't run Python","Read the report: run Python","review a Go PR","execute bash",
                     "What happens if I run Node?","run python, no execution","Run tests in a repo",
                     "research: run a Python example","run this: ```python test```"]:
            self.assertFalse(request(text),text)
    def test_probes(self):
        probe=f["review_probe"]
        q="Review this Rust code\nfn main() {}"
        self.assertEqual(request("Compile Rust locally"),{"rust"})
        for name in e["IMAGES"]:
            self.assertEqual(probe(q.replace("Rust",name)),{name})
        for text in ("Review Rust", "Research this Rust\nfn main() {}",q+"\nno execution",
                     q+"\nno tools",q+"\n//! do not run",q+"\nno compilation",q+"x"*8000,q.replace("Rust","Rust and Python"),
                     "Summarize this:\n"+q,"Review code\n// Rust\nfn f(){}"):
            self.assertFalse(probe(text),text)
        with tempfile.TemporaryDirectory() as tmp:
            for lang in e["IMAGES"]:
                self.assertRaises(e["PackageError"],e["run"],Path(tmp).resolve(),lang,"x",
                                  approved={},stdlib_only=True)
    def test_private(self):
        ok=f["permits"]
        self.assertTrue(ok("analyst-research",{"public-untrusted"}))
        for src in ("local","project","guest-untrusted","unknown"):
            self.assertFalse(ok("analyst-research",{src,"public-untrusted"}))
        self.assertFalse(ok("review-preview",{"local"}))
        self.assertFalse(ok("vm",{"unknown"}))
        self.assertFalse(ok("host",set()))
    def test_reports(self):
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp).resolve()
            key=f["fingerprint"]("test-secret","thread",1)
            f["record"](path,"review","approved",receipt=key)
            f["record"](path,"run","blocked","intent")
            report=path/"umbra-events.jsonl"
            self.assertNotIn("test-secret",report.read_text())
            self.assertEqual(f["summary"](path),[("run/intent",1)])
            self.assertRaises(ValueError,f["record"],path,"run","blocked","unknown private text")
            self.assertEqual(report.stat().st_mode&0o777,0o600)
            report.write_bytes(b"x"*65536)
            f["record"](path,"run","completed")
            self.assertLess(report.stat().st_size,200)
    def test_lock(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp).resolve()
            with e["exclusive"](root):
                self.assertRaises(BlockingIOError,e["run"],root,"python","print(1)")
            self.assertRaises(ValueError,e["run"],root,"shell","true")
            self.assertRaises(ValueError,e["run"],root,"go","a"*33000)
    @unittest.skipUnless(live,"explicit Apple Container integration")
    def test_vm(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp).resolve()
            state=e["status"]()["status"]
            tests=[("python","""import os
assert os.getuid()==65534 and os.listdir('/sys/class/net')==['lo']
assert os.statvfs('/').f_flag & os.ST_RDONLY
assert not os.path.exists('/Users') and not os.path.exists('/var/run/docker.sock')
assert 'SECRET_SENTINEL' not in os.environ
assert int(next(x.split()[1] for x in open('/proc/self/status') if x.startswith('CapEff:')),16)==0
open('scratch','w').write('test')
print('OK')""","completed"),
                ("node","console.log(process.getuid()===65534?'OK':'bad')","completed"),
                ("go",'package main\nimport "fmt"\nfunc main(){fmt.Println("OK")}',"completed"),
                ("rust",'fn main(){assert_eq!(50_i64.saturating_sub(100),-50);println!("OK")}',"completed"),
                ("rust",'struct P; fn main(){let m=Some(&P);let _=m.cloned();}',"failed"),
                ("python","raise SystemExit(7)","failed"),
                ("python","print('x'*20000)","output_limit"),
                ("python","import time;time.sleep(12)","timeout"),
                ("python","import os;assert not os.path.exists('scratch');print('OK')","completed")]
            for lang,code,expected in tests:
                with patch.dict(os.environ,SECRET_SENTINEL="fixture"):
                    row=e["run"](root,lang,code,seconds=2 if expected=="timeout" else 75)
                self.assertEqual(row["status"],expected,row)
                if lang=="rust" and expected=="failed":
                    self.assertIn("E0277",row["untrusted_output"])
                if expected=="completed":
                    self.assertEqual(row["untrusted_output"].strip(),"OK")
                self.assertLessEqual(len(row["untrusted_output"]),e["LIMIT"])
                self.assertEqual(e["status"]()["status"],state)
                print(lang,expected,row["elapsed_ms"],flush=True)


if __name__=="__main__":
    unittest.main()
