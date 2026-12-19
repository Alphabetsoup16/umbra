"""No external services, real caches or credentials required."""
import base64
import hashlib
import io
import json
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"resources"))
import test_resources as resources


class Offline(unittest.TestCase):
    def setUp(self):
        self.root=Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.enterContext(patch.object(resources,"CACHE",self.root))
        self.item=dict(version="1.0.0",resolved="https://registry.npmjs.org/demo/-/demo-1.0.0.tgz")

    def archive(self,member="package/index.js",kind=tarfile.REGTYPE,**kwargs):
        data=io.BytesIO()
        meta=dict(name="demo",version="1.0.0",**kwargs)
        with tarfile.open(fileobj=data,mode="w:gz") as tar:
            for path,body,t in [("package/package.json",json.dumps(meta).encode(),tarfile.REGTYPE),(member,b"ok",kind)]:
                entry=tarfile.TarInfo(path)
                entry.type=t
                entry.size=len(body)
                tar.addfile(entry,io.BytesIO(body))
        sha=hashlib.sha512(data.getvalue())
        self.item["integrity"]="sha512-"+base64.b64encode(sha.digest()).decode()
        key=sha.hexdigest()
        self.path=self.root/key[:2]/key[2:4]/key[4:]
        self.path.parent.mkdir(parents=True,exist_ok=True)
        self.path.write_bytes(data.getvalue())

    def pins(self):
        lock=json.dumps(dict(lockfileVersion=3,packages={"node_modules/demo":self.item}))
        return resources.pins(["demo"],"HEAD",lambda *args: str(len(lock)) if args[0]=="cat-file" else lock)

    def test_locked_only(self):
        self.archive()
        resources.stage(self.pins(),self.root)
        self.assertEqual((self.root/"node_modules/demo/index.js").read_bytes(),b"ok")
        self.assertFalse((self.root/"node_modules/.bin").exists())

    def test_wrong_cache_bytes_and_missing_cache(self):
        self.archive()
        self.path.write_bytes(b"wrong")
        with self.assertRaises(ValueError):
            resources.stage(self.pins(),self.root)
        self.path.unlink()
        (self.root/"node_modules").rmdir()
        with self.assertRaises(ValueError):
            resources.stage(self.pins(),self.root)

    def test_invalid_pins(self):
        self.archive()
        for key,value in [("resolved","file:test"),("link",True),("integrity","sha1-ab"),("hasInstallScript",True)]:
            with patch.dict(self.item,{key:value}), self.assertRaises(ValueError):
                self.pins()

    def test_unsafe_archives(self):
        for i,(name,kind) in enumerate([("package/../x",tarfile.REGTYPE),("package/link",tarfile.SYMTYPE),
                ("package/bin.node",tarfile.REGTYPE),("package/node_modules/x",tarfile.REGTYPE)]):
            self.archive(name,kind)
            dest=self.root/str(i)
            dest.mkdir()
            with self.assertRaises(ValueError):
                resources.stage(self.pins(),dest)
        self.archive(dependencies={"other":"1"})
        with self.assertRaises(ValueError):
            resources.stage(self.pins(),self.root)


class Lifecycle(unittest.TestCase):
    def setUp(self):
        root=self.enterContext(tempfile.TemporaryDirectory())
        self.enterContext(patch.object(resources.sp,"check_output",return_value=root))
        self.lock=Path(root)/"poppy-test-rancher.lock"
        self.calls=[]
        self.ready=False
        self.busy=""
        self.address="127.0.0.1:34567"
        self.enterContext(patch.object(resources,"run",self.run_service))

    def run_service(self,args,*a,**kw):
        self.calls.append(args)
        if "info" in args:
            return "local" if self.ready else None
        if "start" in args:
            self.ready=True
        if "inspect" in args:
            return "healthy"
        if "port" in args:
            return self.address
        if "rm" in args:
            return "removed"
        if "ps" in args:
            return self.busy

    def test_owned_failure_cleanup(self):
        with self.assertRaisesRegex(ValueError,"failed test"):
            with resources.postgres(lambda *args:None) as url:
                self.assertIn("@127.0.0.1:",url)
                raise ValueError("failed test")
        launch=next(args for args in self.calls if "run" in args)
        self.assertIn("--pull=never",launch)
        self.assertIn("127.0.0.1::5432",launch)
        self.assertIn("--tmpfs",launch)
        self.assertIn("rm",self.calls[-3])
        self.assertIn("shutdown",self.calls[-1])
        self.assertFalse(self.lock.exists())

    def test_existing_busy_or_unknown_engine(self):
        for started,other in [(True,""),(False,"active"),(False,None)]:
            self.ready,self.busy=started,other
            with resources.postgres(lambda *args:None):
                pass
            self.assertFalse(any("shutdown" in args for args in self.calls))

    def test_lock_and_loopback(self):
        self.lock.mkdir()
        with self.assertRaisesRegex(ValueError,"lock busy"),resources.postgres(lambda *args:None):
            pass
        self.assertEqual(self.calls,[])
        self.lock.rmdir()
        self.address="0.0.0.0:5432"
        with self.assertRaises(ValueError),resources.postgres(lambda *args:None):
            pass
        self.assertFalse(self.lock.exists())


if __name__=="__main__":
    unittest.main()
