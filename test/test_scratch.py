"""Run with python3 -IB. Scratch tests never use the real home directory."""
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

base = Path(__file__).resolve().parent
module = base/"scratch.py"
if not module.is_file():
    module = base.parent/"integrations/hermes/hermes-umbra/scratch.py"
scratch = runpy.run_path(str(module))
workspace = scratch["workspace"]


class ScratchTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.store = self.root/"runtime/scratch"

    def call(self, action, session="one", **kw):
        return workspace(self.root, session, action=action, **kw)

    def write(self, name="demo.txt", text="hello", session="one"):
        return self.call("write", session, name=name, content=text)

    def test_threads(self):
        a = self.call("create")
        self.assertTrue(a["created"])
        self.assertFalse(self.call("create")["created"])
        self.assertEqual(self.write()["bytes"],5)
        self.assertEqual(self.write(text="hé")["bytes"],3)
        b = self.write(text="second",session="two")
        self.assertNotEqual(a["directory"],b["directory"])
        self.assertEqual(self.call("read",name="demo.txt")["content"],"hé")
        self.assertEqual(self.call("list")["managed_files"],["demo.txt"])
        self.assertTrue(self.call("cleanup")["removed"])
        self.assertFalse(Path(a["directory"]).exists())
        self.assertTrue(Path(b["directory"]).exists())
        self.assertFalse(self.call("cleanup")["exists"])

    def test_limits(self):
        for bad in ("../x","/tmp/x",".env","x/../y","a\\b","x\0","",None,"a"*100,"x..y","a\n"):
            with self.assertRaises(ValueError):
                self.write(bad)
        with self.assertRaises(ValueError):
            self.write(text="é"*17000)
        with self.assertRaises(ValueError):
            self.call("create","")
        with self.assertRaises(ValueError):
            self.call("exec")
        self.assertFalse(self.store.exists())
        for i in range(32):
            self.write(str(i))
        with self.assertRaises(ValueError):
            self.write("extra")
        self.write("0", "edit")

    def test_parent_link(self):
        (self.root/"runtime").symlink_to(self.root)
        with self.assertRaises(OSError):
            self.call("create")
        self.assertFalse((self.root/"scratch").exists())

    def test_foreign_entries(self):
        outside = self.root/"outside"
        outside.write_text("protected")
        outside.chmod(0o600)
        for kind in ("symlink","hardlink","fifo","manual"):
            dest = Path(self.write(session=kind)["directory"])/"demo.txt"
            dest.unlink()
            if kind=="symlink": dest.symlink_to(outside)
            if kind=="hardlink": os.link(outside,dest)
            if kind=="fifo": os.mkfifo(dest,0o600)
            if kind=="manual": dest.write_text("changed")
            for action,kw in [("read",{"name":"demo.txt"}),("cleanup",{}),
                             ("write",{"name":"demo.txt","content":"oops"})]:
                with self.assertRaises((OSError,ValueError)):
                    self.call(action,kind,**kw)
            self.assertTrue(dest.exists())
        self.assertEqual(outside.read_text(),"protected")

    def test_expiry(self):
        a = Path(self.write()["directory"])
        b = Path(self.write(session="two")["directory"])
        (b/"manual").write_text("private")
        for slot in (a,b):
            os.utime(self.store/("."+slot.name),(1,1))
        self.call("create","three")
        self.assertFalse(a.exists())
        self.assertTrue((b/"manual").exists())
        self.assertTrue((b/"demo.txt").exists())

    def test_busy(self):
        with scratch["_store"](self.root):
            with self.assertRaises(BlockingIOError):
                self.call("create")

    def test_preexisting(self):
        slot = Path(self.call("create")["directory"])
        (slot/"mine").write_text("original")
        with self.assertRaises(FileExistsError):
            self.write("mine")
        self.assertEqual((slot/"mine").read_text(),"original")
        with self.assertRaises(ValueError):
            self.call("cleanup")

    def test_interrupted_write(self):
        dest = Path(self.write()["directory"])/"demo.txt"
        with patch("os.replace",side_effect=OSError):
            with self.assertRaises(OSError):
                self.write(text="different")
        self.assertEqual(dest.read_text(),"hello")
        self.assertEqual(os.listdir(dest.parent),["demo.txt"])


if __name__=="__main__":
    unittest.main()
