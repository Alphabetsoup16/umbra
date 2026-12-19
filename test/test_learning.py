"""Synthetic recall probes and non-authoritative recovery receipts. No user data."""
import tempfile
import runpy
import unittest
from pathlib import Path
from unittest.mock import patch
import time

base=Path(__file__).resolve().parent
if not (base/"flows.py").exists():
    base=base.parent/"integrations/hermes/hermes-umbra"
Lessons=runpy.run_path(str(base/"lessons.py"))["Lessons"]
policy=runpy.run_path(str(base/"flows.py"))


class Learning(unittest.TestCase):
    def setUp(self):
        tmp=tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home=Path(tmp.name).resolve()
        self.now=int(time.time())
        self.notes=Lessons(self.home,clock=lambda:self.now)
        self.scope="fixture"
        self.branch=self.notes.save(self.scope,"correction","The release branch is dev","fixture","fact the release branch is")
        self.pref=self.notes.save(self.scope,"preference","Prefer concise Python replies","fixture")
        self.storage=self.notes.save(self.scope,"correction","The disk budget is bounded","fixture")
        self.memory=self.notes.save(self.scope,"correction","Check RAM capacity","fixture")

    def test_redirected_lessons(self):
        base=self.notes.base
        other=base.with_name("redirected")
        base.rename(other)
        base.symlink_to(other)
        with self.assertRaises(ValueError):
            self.notes.recall(self.scope,"release")

    def test_shared_label(self):
        key=self.notes.save(self.scope,"preference","Check other callers first.","shared-compatibility")
        self.assertEqual(self.notes.recall(self.scope,"compatibility")[0]["id"],key)
        self.assertEqual(self.notes.recall(self.scope,"callers")[0]["id"],key)
        for question in ("weather","shared",""):
            self.assertNotIn(key,[r["id"] for r in self.notes.recall(self.scope,question)])
        self.assertFalse(self.notes.recall("other","compatibility"))

    def test_queries(self):
        for key,queries in [(self.branch,["Which release branch?","Where do we ship changes?","Where to deploy?","Which branch do I merge into?"]),
                            (self.storage,["How large is the disk?","Storage budget?","Drive capacity and storage?"]),
                            (self.pref,["Python patterns?","How are Python3 replies formatted?"]),
                            (self.memory,["RAM capacity?","Memory available?"]),
                            (None,["How to cook rice?","Show changes","Short replies",""]) ]:
            for q in queries:
                with self.subTest(q=q):
                    found=self.notes.recall(self.scope,q)
                    self.assertEqual(found[0]["id"] if found else None,key)
                    if key!=self.pref:self.assertNotIn(self.pref,[r["id"] for r in found])

    def test_correction_scope_and_expiry(self):
        key=self.notes.save(self.scope,"correction","Release branch is stable","user","fact release branch is")
        self.assertEqual(key,self.branch)
        self.assertEqual([r["note"] for r in self.notes.recall(self.scope,"release")],["Release branch is stable"])
        self.assertFalse(self.notes.recall("other","release"))
        self.now+=91*86400
        self.assertFalse(self.notes.recall(self.scope,"release"))

    def test_global_and_private(self):
        key=self.notes.save(self.scope,"preference","I prefer short replies","fixture")
        self.assertEqual(self.notes.recall(self.scope,"banana")[0]["id"],key)
        for fake in ["ghp_"+"M"*32,"Bearer "+"Y"*32,"/Users/demo/test","cookie=abc"]:
            self.assertIsNone(self.notes.save(self.scope,"preference",fake,"fixture"))
        self.assertNotIn("ghp_",self.notes.path(self.scope).read_text())

    def test_observations_are_not_receipts(self):
        log=policy["signal"]
        with patch.object(time,"time",return_value=self.now):
            log(self.home,"planning","observe")
            log(self.home,"boundary","scope")
            self.assertRaises(ValueError,log,self.home,"review","approved")
            self.assertRaises(ValueError,log,self.home,"topic","raw text")
            self.assertEqual(policy["signals"](self.home)[("planning","observe")],1)
            self.assertFalse(policy["summary"](self.home))
            self.assertFalse(policy["unsettled"](self.home))
        with patch.object(time,"time",return_value=self.now+8*86400):
            self.assertFalse(policy["signals"](self.home))

    def test_interrupted(self):
        fp=policy["fingerprint"]("fake-credential","fixture")
        log=policy["record"]
        stale=policy["unsettled"]
        with patch.object(time,"time",return_value=self.now):
            log(self.home,"review","started",receipt=fp)
            self.assertFalse(stale(self.home,self.now+15))
            self.assertEqual(stale(self.home,self.now+301),[("review",fp[:12])])
            log(self.home,"review","completed",receipt=fp)
            log(self.home,"run","unknown",receipt=fp)
            self.assertEqual(stale(self.home,self.now+301),[("run",fp[:12])])
            self.assertFalse(stale(self.home,self.now+8*86400))
        file=self.home/"umbra-events.jsonl"
        self.assertNotIn("fake-credential",file.read_text())
        with file.open("a") as f:f.write("bad\n[1,2,3]\n")
        self.assertEqual(stale(self.home,self.now),[("run",fp[:12])])
        self.assertRaises(ValueError,log,self.home,"run","unknown",receipt="fake-credential")


    def test_research_replay(self):
        record=policy["record_research"]
        replay=policy["research_replay"]
        import os
        with patch.dict(os.environ,{},clear=True):
            record(self.home,["paper.blocked","paper.failed","web.ok"])
            early=replay(self.home)
            self.assertEqual(early["scored"],0)
            self.assertEqual(early["switch_ok"],1)
            self.assertEqual(early["retry_ok"],0)
            record(self.home,["paper.failed","web.ok"])
            stats=replay(self.home)
            self.assertEqual((stats["pairs"],stats["scored"],stats["hits"],stats["frequency"]),(3,1,1,0))
            self.assertLess(stats["brier_sum"],stats["baseline_sum"])
            record(self.home,["web.ok"])
            self.assertEqual(replay(self.home)["scored"],1)

    def test_research_privacy(self):
        import os
        record=policy["record_research"]
        replay=policy["research_replay"]
        path=self.home/"umbra-research.jsonl"
        with patch.dict(os.environ,{},clear=True):
            for key in ("UMBRA_PREDICT","UMBRA_HOME","UMBRA_LAB","NODE_TEST_CONTEXT",
                        "AGENT_MEMORY_HOME","PYTEST_CURRENT_TEST","UMBRA_COORD"):
                with patch.dict(os.environ,{key:"off"}):
                    record(self.home,["read.ok"])
            for bad in ([],["web.ok","user text"],["math.ok"]*33,[{}]):
                record(self.home,bad)
            self.assertFalse(path.exists())
            for _ in range(250):
                record(self.home,["read.failed"]*32)
            self.assertLessEqual(path.stat().st_size,65536)
            self.assertGreater(replay(self.home)["turns"],0)
            path.chmod(0o644)
            self.assertFalse(replay(self.home))
            path.chmod(0o600)
            path.write_text('bad\n[1,["web.ok"]]\n')
            self.assertFalse(replay(self.home))
            with patch("time.time",return_value=self.now-2):
                record(self.home,["web.ok"])
            with patch("time.time",return_value=self.now-3):
                record(self.home,["web.ok"])
            self.assertEqual(replay(self.home)["clock_reversal"],1)
            path.unlink()
            path.symlink_to(self.home/"missing")
            record(self.home,["web.ok"])
            self.assertFalse(replay(self.home))
            self.assertFalse((self.home/"missing").exists())

    def test_research_labels(self):
        step=policy["research_step"]
        self.assertIsNone(step("read_file",{"name":"secret"},None))
        self.assertEqual(step("public_web_fetch",{"results":[{"content":"text","error":"bad"}]},None),"read.empty")
        self.assertEqual(step("public_web_fetch",{"results":[{"content":"text"}]},None),"read.ok")
        self.assertEqual(step("paper_search",{"privacy_block":True},"failed"),"paper.blocked")
        self.assertEqual(step("calculate",{"results":[{"exact":0}]},None),"math.ok")
        self.assertEqual(step("calculate",None,"failed"),"math.failed")

if __name__=="__main__":
    unittest.main()
