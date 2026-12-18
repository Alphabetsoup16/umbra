"""Synthetic lifecycle, storage, scoring and isolation contracts; no model calls."""
import json
import os
import re
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT/"test/reference"), str(ROOT/"src")]
import predict as engine
import predict_store as storage


CONTRACT=json.loads(Path(__file__).with_name("prediction-contract.json").read_text())


class Predict(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.scope = ("project","tree","branch","head")
        self.now = 20000000
        self.db = self.enterContext(storage.store(self.home))
        self.pid,self.scope_id = engine.ids(self.db,self.scope)

    def action(self,action,actor="a",goal=None,profile="",outcome="",edits=None,refs=None,host="codex"):
        self.now+=2
        engine.step(self.db,self.pid,self.scope_id,actor,host,self.now,action,goal,[],
                    refs or [],edits or [],outcome,profile)

    def latest(self,actor="a"):
        return json.loads(self.db.execute("SELECT body FROM streams WHERE actor=?",(actor,)).fetchone()[0])

    def report(self, option="replay"):
        from calibration import analyze
        return analyze(list(self.db.execute("SELECT * FROM episodes ORDER BY rowid")),option)["by_host"]

    def turn(self, request, actor="a",host="codex",omit=None,stop=True,refs=None,correction=False):
        self.now+=2
        engine.step(self.db,self.pid,self.scope_id,actor,host,self.now,
                    "correction" if correction else request or "start",request,[],
                    refs or [],[],"","",omit=omit or [],origin="request",request=request)
        if stop:
            self.action("stop",actor=actor,host=host)
            return self.latest(actor)["follow"]

    def test_first_objective_and_negation(self):
        for prompt,label in CONTRACT["requests"]:
            self.assertEqual(engine.parse_request(prompt)[2] or "",label,prompt)

    def test_grading_windows(self):
        for name,limit,steps in CONTRACT["windows"]:
            for age,step,expected in [(limit,steps,0),(limit+1,steps,None),(-1,steps,None)]:
                event=dict(at=5,steps=step-1,base="edit",refs=[],picks={name:"search"})
                scores,_=engine.settle([event],"edit",set(),5+age)
                self.assertEqual(scores.get(name,[[None]])[0][0],expected,(name,age))

    def tracked(self,goal="debug",actor="a",host="codex",profile="python",path="tracked"):
        self.now+=2
        engine.step(self.db,self.pid,self.scope_id,actor,host,self.now,"edit",goal,[],[],[path],
                    "",profile,current=(path,"digest"))

    def check_after(self,goal,failed,delay=6):
        self.tracked(goal)
        self.now+=delay-2
        self.action("check",profile="python",outcome="failed" if failed else "passed")

    def test_scoped_failure_learning_and_exact_warning_timing(self):
        for _ in range(8):
            self.check_after("debug",True)
        self.check_after("debug",True,delay=4)
        self.check_after("debug",False)
        value=self.report()["codex"]["shadow_value"]
        self.assertEqual(value["risk"]["cold"],6)
        sim=value["simulation"]
        self.assertEqual((sim["timely"],sim["late"],sim["false_alarms"]),(2,1,1))
        self.assertEqual(sim["sent"],0)
        self.assertIsNone(sim["prevented_failures"])
        for agent,profile in (("hermes","python"),("codex","go"),("antigravity","python")):
            self.tracked(actor=agent,host=agent,profile=profile)
            self.assertIsNone(self.latest(agent)["shadow"]["risk"]["base"])

    def test_challenger_earns_selection_and_retires_after_drift(self):
        for i in range(36):
            self.check_after("debug",True)
            self.check_after("implement",False)
        self.tracked()
        self.assertEqual(self.latest()["shadow"]["risk"]["selected"],"specific")
        metrics=self.report()["codex"]["shadow_value"]["risk"]
        self.assertLess(metrics["brier"]["adaptive"],metrics["brier"]["base"])
        for i in range(60):
            self.check_after("debug",i%2==0)
            self.check_after("implement",i%2==0)
        self.tracked()
        self.assertEqual(self.latest()["shadow"]["risk"]["selected"],"base")

    def test_invalid_censored_and_replaced_predictions_do_not_train(self):
        for profile,outcome in (("python","inconclusive"),("group","passed"),("go","failed")):
            self.tracked()
            self.action("check",profile=profile,outcome=outcome)
        self.tracked()
        self.now+=301
        self.action("check",profile="python",outcome="failed")
        self.tracked()
        for _ in range(8):
            self.action("inspect")
        self.action("check",profile="python",outcome="failed")
        self.tracked()
        self.action("correction")
        self.action("check",profile="python",outcome="failed")
        self.tracked()
        self.action("edit",edits=["a","b"],profile="python")
        self.action("check",profile="python",outcome="failed")
        self.assertEqual(self.report()["codex"]["shadow_value"]["risk"]["graded"],0)
        self.assertEqual(self.db.execute("SELECT count(*) FROM patterns WHERE context LIKE 'risk:%'").fetchone()[0],0)

    def test_preparation_bounds_and_partial_history(self):
        from foresight import span
        from calibration import analyze
        self.assertEqual(span(b"x\n"*100,2)["lines"],32)
        self.assertIsNone(span(b"x"*5000,1))
        self.assertIsNone(span(b"x",9999))
        self.assertEqual(span(b"abc\nxyz",2)["size"],3)
        for path in ("target","different"):
            self.now+=2
            engine.step(self.db,self.pid,self.scope_id,"a","codex",self.now,"inspect",None,[],
                        [],[],"","",window=dict(key="target",size=42,us=1))
            self.tracked(path=path)
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        def metrics(data):
            return analyze(data,"stats")["by_host"]["codex"]["shadow_value"]["preparation"]
        self.assertEqual((metrics(rows)["matched"],metrics(rows)["different_target"]),(1,1))
        self.assertEqual(metrics(rows[1:])["matched"],0)
        self.assertEqual(metrics(rows[1:])["ungraded"],0)
        self.assertIsNone(metrics(rows)["tokens_saved"])

    def collaboration(self, actor,host="codex",sequence=("search","inspect","edit"),omit=None):
        self.turn("locate",actor,host,omit,stop=False)
        for action in sequence:
            self.action(action,actor,host=host)
        self.action("stop",actor,host=host)
        self.turn("review",actor,host)

    def experiments(self,host="codex"):
        return self.report()[host]["decisions"]["holdout"]["experiments"]

    def test_collection_coverage_and_private_exclusions(self):
        from calibration import analyze
        self.action("check",profile="node",outcome="passed")
        row = dict(self.db.execute("SELECT * FROM episodes").fetchone())
        data = json.loads(row["scores"])
        data["v3"]["assigned"] = True
        row["scores"] = json.dumps(data)
        rows = [row, dict(row, exposed=True), dict(row, scores="{}")]
        data["v3"]["assigned"] = False
        rows.append(dict(row, host="hermes", scores=json.dumps(data)))
        report = analyze(rows, "stats")
        self.assertEqual(report["retained_events"], 4)
        self.assertEqual(report["excluded_events"], 3)
        self.assertEqual(report["unobserved_hosts"], ["antigravity","claude"])
        counts = report["collection"]
        self.assertEqual(counts["codex"]["coverage"], "runner_only")
        self.assertEqual(counts["codex"]["exposed"], 1)
        self.assertEqual(counts["codex"]["legacy"], 1)
        self.assertEqual(counts["hermes"]["coverage"], "excluded_only")
        self.assertEqual(counts["hermes"]["unassigned"], 1)
        self.assertNotIn("hermes",report["by_host"])
        self.assertFalse(report["automatic_promotion"])
        self.assertNotIn("sid",json.dumps(counts))
        self.assertEqual(analyze([], "stats")["collection"], {})
        legacy = analyze([{"scores":"{}"}], "stats")
        self.assertEqual(legacy["collection"]["unknown"]["legacy"],1)
        self.assertEqual(legacy["by_host"],{})

    def test_pooling_mask_support_and_adaptive_recovery(self):
        from experiments import smooth, share
        import decisions
        key = ("agent","debug","inspect",3,"none",0)
        labels = decisions.choices(key)
        prior = smooth(labels, [{"edit":500,"check":800,"inspect":3}])
        self.assertEqual(set(prior), {"inspect","search"})
        self.assertAlmostEqual(sum(prior.values()), 1)
        exact = smooth(labels, [{"inspect":100}, {"search":24}])
        self.assertGreater(exact["search"], .8)
        self.assertEqual(decisions.decide(exact,4)[1],"sparse")
        weight = .5
        for _ in range(100):
            weight = share(weight,(0,2))
        self.assertTrue(.9 < weight < 1)
        for _ in range(10):
            weight = share(weight,(2,0))
        self.assertTrue(0 < weight < .1)

    def test_simulation_idles_on_ties_and_never_prepares_mutations(self):
        from experiments import plan, Replay
        for label in ("edit","attempt","check",None):
            self.assertIsNone(plan({label:1}, label))
        self.assertIsNone(plan({"search":2/3},"search"))
        sim = Replay()
        probs = dict.fromkeys(("exact","hierarchical","adaptive","frozen","recent"),{"inspect":.9,"edit":.1})
        picks = dict.fromkeys(probs,"inspect")
        for i,(delay,label) in enumerate([(4,"inspect"),(5,"inspect"),(8,"edit")]):
            sim.grade(i,"agent",dict(actual=label,seconds=delay),probs,picks)
        self.assertEqual(sim.preparations["adaptive"],dict(issued=3,matched=1,late=1,wasted=1))
        self.assertEqual(sim.leads["agent"]["adaptive"],9)
        self.assertNotIn("recorded",sim.summary()["agent"])
        self.assertAlmostEqual(sim.summary()["agent"]["exact"],(2*.02+1.62)/3,places=5)

    def test_read_lookahead_has_one_slot_and_stops_at_side_effects(self):
        from collections import Counter, defaultdict
        from decisions import successor, distribution, compare_reads
        key = ("interaction","locate","locate",0,"none",0)
        next_key = successor(key,"search")
        model = {next_key:{"inspect":40}}
        def run(first="search", delay=6, follow=True, mask=0, n=20):
            event = dict(at=100, position=0, decision=dict(actual=first, seconds=delay))
            event["line"] = [event]
            if follow:
                event["line"].append(dict(at=108,decision=dict(actual="inspect",seconds=8,
                    key=("agent","locate","search",mask,"none",0))))
            stats = defaultdict(Counter)
            probs,_ = distribution({"search":10,"inspect":10},key)
            compare_reads(stats,event,key,model,probs,n,None)
            return stats
        self.assertEqual(run()["one"], {"idle":1})
        self.assertEqual(run()["two"], {"issued":1,"matched":1,"lead_seconds":14})
        self.assertEqual(run(first="inspect",delay=2)["two"]["late"],1)
        for action in ("edit","attempt","check"):
            self.assertEqual(run(first=action)["two"]["wasted"],1)
        self.assertEqual(run(follow=False)["two"]["ungraded"],1)
        self.assertEqual(run(mask=2)["two"]["ungraded"],1)
        self.assertEqual(run(n=4),{})
        model[successor(key,"inspect")] = {"search":40}
        self.assertEqual(run()["two"],{"idle":1})

    def test_challengers_and_planning_are_host_local_and_replay_only(self):
        for host in ("codex","antigravity","hermes"):
            for i in range(35):
                self.collaboration(host+str(i),host,sequence=("inspect","search"))
        before = self.db.total_changes
        replay = self.report()
        self.assertEqual(self.db.total_changes,before)
        for host, result in replay.items():
            self.assertNotIn("holdout",self.report("stats")[host]["decisions"])
            x = result["decisions"]["holdout"]["experiments"]
            self.assertEqual(x["status"],"shadow")
            for role in ("interaction","agent","request"):
                for name in ("hierarchical","adaptive","exact"):
                    self.assertGreater(x["policies"][role][name]["correct"],0)
                    self.assertIn(name,x["brier"][role])
                    pair = x["comparisons"][name][role]
                    self.assertLessEqual(pair[name],pair["budget"])
                    self.assertLessEqual(pair["recorded"],pair["budget"])
            self.assertNotIn(host,json.dumps(x))
            self.assertGreater(x["preparation"]["hierarchical"]["issued"],0)

    def test_replay_shift_controls_and_matched_coverage(self):
        for i in range(200):
            self.collaboration(str(i),sequence=("search" if i<140 else "inspect",))
        before=self.db.total_changes
        x=self.experiments()
        self.assertEqual(self.db.total_changes,before)
        self.assertEqual(x["status"],"shadow")
        p=x["policies"]["interaction"]
        self.assertEqual(p["frozen"]["wrong"],60)
        self.assertGreater(p["adaptive"]["correct"],p["exact"]["correct"])
        self.assertLess(x["brier"]["interaction"]["adaptive"],x["brier"]["interaction"]["frozen"])
        pair = x["incremental"]["weighting"]["interaction"]
        self.assertLessEqual(pair["adaptive"],pair["budget"])
        self.assertLessEqual(pair["recent"],pair["budget"])
        self.assertGreater(p["recent"]["correct"],p["recorded"]["correct"])
        self.assertGreater(p["recent"]["silent"],0)
        self.assertLess(p["guarded"]["wrong"],p["recorded"]["wrong"])
        self.assertEqual(p["guarded"]["correct"],p["recorded"]["correct"])
        match=x["matched_correct"]["interaction"]
        self.assertEqual(match["budget"],min(v["cases"]-v["silent"] for v in
                                            (p["recent"],p["recorded"])))
        self.assertLessEqual(match["recent"],match["budget"])
        self.assertEqual(x["timing"]["opening"]["cases"],60)
        self.assertNotIn("holdout",self.report("stats")["codex"]["decisions"])

    def test_shared_first_read_only_for_converging_goals(self):
        for host in ("codex","antigravity","hermes"):
            for i in range(60):
                actor=host+str(i)
                self.turn("locate",actor,host)
                self.turn("debug" if i%2 else "review",actor,host,stop=False)
                action="inspect" if i%2 or host!="hermes" else "search"
                self.action(action,actor,host=host)
        reports=self.report()
        for host,report in reports.items():
            shared=report["decisions"]["holdout"]["experiments"]["shared_read"]
            self.assertEqual(shared.get("issued",0),0 if host=="hermes" else 18)
            self.assertEqual(shared.get("correct",0),shared.get("issued",0))

    def test_repeat_failure_signal_uses_prior_profile_and_counts_false_alarms(self):
        for i in range(50):
            actor=str(i)
            self.tracked(actor=actor)
            self.action("check",actor,profile="python",outcome="failed")
            self.action("check",actor,profile="go" if i==49 else "python",
                        outcome="passed" if i==48 else "failed")
        x=self.experiments()
        self.assertEqual(x["timing"]["after_failure"]["cases"],15)
        self.assertEqual(x["repeat_failure"],dict(flagged=14,repeat_failures=13,
                                                   false_alarms=1,missed=0,unknown=1,ungraded_flags=1))

    def test_overlapping_session_labels_stay_in_the_future(self):
        import decisions
        key=decisions.context("agent","debug","search",[],"none",False)
        def row(i,issued,answer):
            return dict(session=i,at=i,decision=dict(key=key,actual=answer,seconds=i-issued,
                        reason="ranked",top="inspect",confidence=.8))
        events=[row(i,i-1,"inspect") for i in range(70)]
        events.extend(row(i,i-1,"edit") for i in range(70,99))
        events.append(row(99,71,"inspect"))
        x=decisions.holdout(events)["experiments"]
        self.assertEqual(x["excluded_overlap"],1)
        # The late answer at 99 was predicted at 71, when only one edit was known.
        # Changing that answer must remove one hit, despite the later edit streak.
        events[-1]["decision"]["actual"]="edit"
        later=decisions.holdout(events)["experiments"]
        self.assertEqual(x["policies"]["agent"]["recent"]["correct"],
                         later["policies"]["agent"]["recent"]["correct"]+1)
        for name in ("hierarchical","adaptive"):
            self.assertEqual(x["policies"]["agent"][name]["correct"],
                             later["policies"]["agent"][name]["correct"]+1)
        events.reverse()
        self.assertEqual(decisions.holdout(events)["experiments"]["status"],"clock_reversal")

    def test_matching_is_blind_to_outcomes_and_respects_abstention(self):
        import decisions
        ranked={"agent":{"recent":[(.8,False),(.8,True)],"recorded":[(.9,True)]}}
        self.assertEqual(decisions.matched_hits(ranked),
                         {"agent":dict(budget=1,recent=0,recorded=1)})
        for i in range(30):
            self.collaboration("reused",sequence=("inspect",))
        self.assertEqual(self.experiments()["status"],"insufficient")

    def test_ambiguous_requests_require_independent_read_evidence(self):
        import decisions
        probs={"debug":.4,"review":.4,"verify":.2}
        starts={("debug",0):{"inspect":10},("review",0):{"inspect":10}}
        self.assertEqual(decisions.common_read(probs,20,0,starts),"inspect")
        self.assertIsNone(decisions.common_read(probs,20,1,starts))
        self.assertIsNone(decisions.common_read(probs,3,0,starts))
        for counts in ({"inspect":4},{"edit":10},{"search":10}):
            starts["review",0]=counts
            self.assertIsNone(decisions.common_read(probs,20,0,starts))

    def test_role_models_and_frozen_recursive_replay(self):
        for host in ("codex","hermes","antigravity"):
            for i in range(36):
                self.collaboration(host+str(i),host)
        before=self.db.total_changes
        reports=self.report()
        self.assertEqual(self.db.total_changes,before)
        for host,report in reports.items():
            decisions=report["decisions"]
            self.assertFalse(decisions["automatic_promotion"])
            self.assertEqual(decisions["request_author"],"unknown")
            for role,n in (("interaction",36),("agent",72),("request",36)):
                result=decisions[role]
                self.assertEqual(result["observed"],n)
                self.assertGreater(result["abstentions"]["sparse"],0)
                self.assertEqual(result["accuracy"],1)
                self.assertLessEqual(result["brier"],1)
            sim=decisions["holdout"]["simulation"]
            self.assertGreater(sim["complete"],0)
            self.assertEqual(sim["exact_hits"],sim["complete"])

    def test_excluded_actions_corrections_and_silence_do_not_train(self):
        self.turn("locate",omit=["check","edit"],stop=False)
        pending=self.latest()["decision"]
        self.assertEqual(set(pending["probs"]),{"search","inspect"})
        self.action("edit")
        self.action("stop")
        self.turn("debug",correction=True)
        self.turn("locate",actor="b",stop=False)
        self.now+=301
        self.action("inspect",actor="b")
        data=self.report()["codex"]["decisions"]
        self.assertEqual(data["interaction"]["outside_choices"],1)
        self.assertEqual(data["interaction"]["observed"],0)
        self.assertEqual(data["request"]["observed"],0)
        self.assertIsNone(data["agent"]["accuracy"])

    def test_no_retroactive_calibration_and_suppression_when_ambiguous(self):
        self.turn("locate","prior",stop=False)
        original=self.latest("prior")["decision"]
        for i in range(40):
            self.collaboration(str(i),sequence=("search" if i%2 else "inspect",))
        self.assertEqual(self.latest("prior")["decision"],original)
        data=self.report()["codex"]["decisions"]["interaction"]
        self.assertGreater(data["abstentions"]["uncertain"],20)
        self.assertLess(data["coverage"],.2)
        self.assertIsNotNone(data["adjusted_top_brier"])

    def test_held_out_shift_is_detected_and_session_reuse_excluded(self):
        for i in range(160):
            self.collaboration(str(i),sequence=("search" if i<136 else "inspect",))
        data=self.report()["codex"]["decisions"]["holdout"]
        self.assertEqual(data["sessions"],48)
        self.assertEqual(data["roles"]["interaction"]["drift"],-1)
        self.assertIsNone(data["roles"]["agent"]["drift"])
        self.assertEqual(data["simulation"]["issued"],0)
        for i in range(20):
            self.collaboration("same",host="hermes")
        self.assertEqual(self.report()["hermes"]["decisions"]["holdout"]["sessions"],0)

    def test_context_changes_the_winner_on_unseen_sessions(self):
        # Same request, different constraints. The frequency and previous-signal
        # baselines see the same targets, but cannot disambiguate two allowed actions.
        for i in range(100):
            self.collaboration(str(i),sequence=("inspect" if i%2 else "search",),
                               omit=["edit"] if i%2 else [])
        held=self.report()["codex"]["decisions"]["holdout"]["roles"]["interaction"]
        self.assertEqual(held["accuracy"],1)
        self.assertEqual(held["previous_signal"],.5)
        self.assertEqual(held["frequency"],.5)

    def test_frozen_predictions_age_and_confidence_are_independent(self):
        import decisions
        key=decisions.context("agent","locate","search",[],"none",False)
        for _ in range(15):
            engine.learn(self.db,self.pid,"codex","decision",["decision:"+"/".join(map(str,key))],
                         "inspect",self.now)
        old=decisions.issue(self.db,self.pid,"codex",self.now,key,engine.decay)
        for _ in range(15):
            engine.learn(self.db,self.pid,"codex","decision",[old["bucket"]],"miss",self.now)
        new=decisions.issue(self.db,self.pid,"codex",self.now,key,engine.decay)
        self.assertLess(new["confidence"],old["confidence"])
        self.assertEqual(new["probs"],old["probs"])
        result=decisions.resolve(self.db,self.pid,"codex",self.now,new,"inspect",engine.learn)
        self.assertEqual(result["reason"],"unreliable")
        self.assertIsNone(decisions.resolve(self.db,self.pid,"codex",self.now+301,old,"edit",engine.learn))

    def test_personalized_order_and_baseline_for_all_hosts(self):
        for host in ("codex","hermes","antigravity"):
            for i in range(4):
                actor=host+str(i)
                issued=self.turn("locate",actor,host)
                self.assertEqual(issued["pick"],["explain",None,"review","review"][i])
                self.turn("review",actor,host)
        for report in self.report().values():
            score=report["next_intent"]
            self.assertEqual((score["recognized"],score["graded"],score["hits"]),(4,3,2))
            self.assertEqual((score["personalized"],score["baseline_hits"]),(2,0))
            self.assertFalse(score["automatic_promotion"])
        self.assertEqual(self.turn("locate","other","human")["pick"],"explain")
        self.pid,_=engine.ids(self.db,("other","tree","branch","head"))
        self.assertEqual(self.turn("locate","new","codex")["pick"],"explain")

    def test_unknown_redirect_expired_and_duplicate_stops(self):
        issued=self.turn("locate")
        self.action("stop")
        self.assertEqual(issued,self.latest()["follow"])
        self.turn(None)
        self.turn("locate")
        self.turn("review",correction=True)
        self.now+=1801
        self.turn("locate")
        self.scope_id=b"changed"
        self.turn("review")
        report=self.report()["codex"]["next_intent"]
        self.assertEqual((report["followups"],report["redirects"],report["graded"]),(2,1,0))
        self.assertIsNone(report["accuracy"])

    def test_live_peers_are_scoped_and_never_authority(self):
        ref=[["file","version"]]
        self.turn("implement","worker","hermes",stop=False,refs=ref)
        self.action("edit","worker",profile="go",edits=["file"],host="hermes")
        issued=self.turn("review","reviewer","codex",refs=ref)
        self.assertIn("possible_handoff",issued["peers"])
        self.assertEqual(issued["gate"],"coordinate")
        self.turn("locate","reviewer","codex")
        self.assertEqual(self.report()["codex"]["next_intent"]["peer_signals"]["shared_target"],1)
        self.assertEqual(self.turn("review","different","codex",refs=[["other","v"]])["peers"],[])
        self.turn("implement","second","antigravity",stop=False)
        self.action("edit","second",profile="go",edits=["other"],host="antigravity")
        self.action("stop","second",host="antigravity")
        self.assertIn("possible_duplicate_check",self.latest("second")["follow"]["peers"])
        self.now+=301
        self.assertEqual(self.turn("review","late","codex",refs=ref)["peers"],[])

    def test_readiness_exclusions_and_receipts(self):
        self.assertEqual(self.turn("review",omit=["edit"])["gate"],"excluded")
        self.assertEqual(self.turn("commit",actor="b")["gate"],"approval_required")
        self.turn("implement",actor="c",stop=False)
        self.action("edit",actor="c",profile="python")
        self.action("check",actor="c",profile="go",outcome="passed")
        self.action("stop",actor="c")
        self.assertEqual(self.latest("c")["follow"]["gate"],"unresolved_check")
        self.turn("verify",actor="d",stop=False)
        self.action("edit",actor="d",profile="go")
        self.action("check",actor="d",profile="go",outcome="failed")
        self.action("stop",actor="d")
        self.assertEqual(self.latest("d")["follow"]["pick"],"debug")

    def test_ordered_branches_per_host_and_cold_prefix(self):
        from calibration import replay,frames
        for host in ("codex","hermes","antigravity"):
            for i in range(8):
                actor=host+str(i)
                self.action("locate",actor,goal="locate",host=host)
                branches=self.latest(actor)["branches"]
                self.assertLessEqual(len(branches),3)
                self.assertEqual(len(branches),min(2,max(0,i-2)))
                for a in (("inspect","search","attempt") if i%2 else ("search","inspect","edit")):
                    self.action(a,actor,host=host)
        for report in self.report().values():
            paths=report["trajectories"]
            self.assertEqual(paths["opportunities"],8)
            scores=paths["policies"]
            self.assertEqual(scores["recorded"]["hits"],4)
            self.assertEqual(scores["recorded"],scores["cold"])
            self.assertEqual(scores["repeat"]["hits"],0)
            self.assertEqual(scores["ignore_goal"]["hits"],4)
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        for limit in (5,18,len(rows)):
            events=list(frames(rows[:limit]))
            replay(events)
            for e in events:
                self.assertEqual(e["branches"],e["cold"])
        engine.step(self.db,self.pid,self.scope_id,"limited","codex",self.now+1,
                    "locate","locate",[],[],[],"","",omit=["edit","check"])
        self.assertEqual(self.latest("limited")["branches"],[])

    def test_drift_invalidates_pending_gaps_targets_and_branches(self):
        self.action("debug",goal="debug")
        self.action("edit",profile="go",refs=[["key","digest"]])
        self.action("correction",goal="debug")
        after=self.latest()
        self.assertEqual(after["seq"],["correction"])
        self.assertEqual((after["profile"],after["refs"],after["gaps"]),("",[],[]))
        self.action("inspect")
        self.action("review",goal="review")
        engine.step(self.db,self.pid,self.scope_id,"a","codex",self.now+2,
                    "review","review",[],[],[],"","",omit=["edit"])
        report=self.report()["codex"]
        self.assertEqual(report["outcomes"]["resets"],dict(correction=1,goal=1,constraints=1))
        self.assertEqual(report["outcomes"]["before_redirect"]["edit → correction"],1)
        self.assertEqual(report["trajectories"]["opportunities"],0)
        self.assertEqual(report["capabilities"]["next"]["opportunities"],2)

    def test_outcomes_require_attribution_and_matching_profile(self):
        self.action("attempt")
        self.action("edit",profile="go")
        self.action("check",profile="node",outcome="passed")
        self.action("check",profile="go",outcome="failed")
        self.action("edit",profile="go")
        self.action("check",profile="go",outcome="passed")
        self.action("check",profile="go",outcome="inconclusive")
        self.action("inspect",actor="b")
        self.action("check",actor=None,profile="go",outcome="passed")
        report=self.report()["codex"]["outcomes"]
        self.assertEqual(report["origins"],dict(tool=4,runner=4))
        self.assertEqual(report["checks"],dict(unmatched=1,failed=1,passed=1,
                         post_failure_edits_rechecked=1,recovered=1,inconclusive=1))

    def test_old_rows_and_slow_followups_never_count_as_branch_hits(self):
        from calibration import analyze
        for event in ("debug","inspect","search","edit"):
            self.action(event)
        self.now+=301
        self.action("check",outcome="passed",profile="go")
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        old=json.loads(rows[0]["scores"])
        for field in ("branches","origin","boundary"):
            del old["v3"][field]
        rows[0]=dict(rows[0],scores=json.dumps(old))
        report=analyze(rows,"replay")["by_host"]["codex"]
        self.assertEqual(report["trajectory_events"],4)
        self.assertEqual(report["trajectories"]["opportunities"],0)

    def test_scores_only_after_observation(self):
        self.action("edit",refs=[["test","digest"]],profile="go")
        self.assertEqual(engine.stats(self.db,self.pid,self.now)["scores"],{})
        self.action("check",profile="go",outcome="failed")
        state=self.latest()
        self.assertIn("check",state["gaps"])
        self.action("edit",edits=["test"],profile="go")
        scores=engine.stats(self.db,self.pid,self.now)["scores"]
        self.assertEqual(scores["file"]["hits"],1)
        self.assertEqual(scores["next"]["evaluated"],2)
        self.assertEqual(scores["next"]["hits"],1)
        self.assertEqual(scores["next"]["repeat_hits"],0)

    def test_no_credit_for_unrelated_checks_or_ambiguous_actor(self):
        self.action("edit",profile="go")
        self.action("check",actor=None,profile="node",outcome="passed")
        self.assertIn("check",self.latest()["gaps"])
        self.action("edit",actor="b",profile="go")
        before=self.db.execute("SELECT count(*) FROM episodes").fetchone()[0]
        self.action("check",actor=None,profile="go",outcome="passed")
        self.assertEqual(self.db.execute("SELECT count(*) FROM episodes").fetchone()[0],before)
        for actor in ("a","b"):
            self.assertIn("check",self.latest(actor)["gaps"])
        self.action("check",profile="go",outcome="passed")
        self.assertEqual(self.latest()["gaps"],["review"])

    def test_learn_specific_suffix_and_forget(self):
        for i in range(14):
            for event in ("debug","edit","review"):
                self.action(event,goal="debug")
        self.action("debug",goal="debug")
        self.action("edit",goal="debug")
        state=self.latest()
        self.assertEqual(state["picks"]["next"],"review")
        self.assertTrue(any("suffix" in r for r in state["why"]["review"]))
        self.assertTrue(any("episodes" in r for reasons in state["why"].values() for r in reasons))
        other=engine.forecast(self.db,b"other","codex","debug",["edit"],[],[],self.now)
        self.assertEqual(other[0]["next"],"check")
        self.assertFalse(engine.stats(self.db,self.pid,self.now+91*storage.DAY)["patterns"])
        storage.forget(self.db,self.pid)
        for table in storage.TABLES:
            self.assertEqual(self.db.execute(f"SELECT count(*) FROM {table}").fetchone()[0],0)

    def test_lookup_is_not_permission_or_an_intent_to_run_tests(self):
        for query in ("Locate units_needed in units.py and its caller in test_units.py. No changes or tests.",
                      "Local only. In phase6-lab, locate batches_needed and its test caller. Do not edit, run tests or send an external review.",
                      "Find the test file without running tests", "Where is test.js? Skip verification."):
            self.assertEqual(engine.brief(query),("locate",[]))
        self.assertEqual(engine.brief("Fix rounding, review and verify"),("debug",["check","review"]))
        self.assertEqual(engine.brief("Run tests. Do not review"),("verify",["check"]))
        omit=engine.excluded("Read-only. No changes or tests.")
        self.assertEqual(set(omit),{"edit","verify","check"})
        picks,_=engine.forecast(self.db,self.pid,"codex","debug",["debug"],["check"],True,self.now,omit)
        self.assertFalse(set(omit).intersection(picks.values()))

    def test_abstention_dedup_timeout_and_lookahead(self):
        self.action("start")
        self.assertEqual(self.latest()["picks"],{})
        self.action("debug",goal="debug")
        self.now-=2
        self.action("debug",goal="debug")
        self.assertEqual(engine.stats(self.db,self.pid,self.now)["actions"]["debug"],1)
        self.now+=301
        self.action("review")
        self.assertNotIn("next",engine.stats(self.db,self.pid,self.now)["scores"])
        self.now+=4000
        self.action("edit")
        self.assertEqual(self.latest()["seq"],["edit"])
        for i in range(10):
            self.action("edit")
        self.assertLessEqual(len(self.latest()["pending"]),8)
        self.assertIn("session",engine.stats(self.db,self.pid,self.now)["scores"])

    def test_shadow_thresholds_independence_and_replay(self):
        from calibration import analyze,score,prepare,preferences
        self.assertEqual(preferences("Don't ask before editing",False),[])
        self.assertEqual(preferences("I prefer no new dependencies",False),[["instruction","minimal_dependencies"]])
        events=[]
        for i in range(30):
            for j in range(36):
                action=("inspect","search","edit")[j%3]
                next_action=("search","edit","inspect")[j%3]
                events.append(dict(reset=j==0,sid=i,host="codex",action=action,at=i*100+j,
                                   edits=[],forecast={"next":next_action},profile=""))
        prepare(events)
        good=score(events,"next","forecast")
        self.assertEqual(good["state"],"review_candidate")
        self.assertEqual(good["accuracy"],1)
        self.assertEqual(good["coverage"],1)
        self.assertEqual(good["median_lead_seconds"],1)
        for row in events:
            row["forecast"]["next"]=row["action"]
        self.assertIn("baseline",score(events,"next","forecast")["missing"])
        for row in events:
            row["sid"]=1
        self.assertIn("sessions",score(events,"next","forecast")["missing"])
        self.assertEqual(analyze([{"scores":"{}"}],"readiness")["eligible_events"],0)

    def test_replay_uses_only_prior_events_and_excludes_exposed(self):
        from calibration import frames,replay,analyze
        for i in range(15):
            for a in ("debug","edit","review"):
                self.action(a,goal="debug")
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        sample=list(frames(rows))
        replay(sample)
        for event in sample:
            self.assertEqual(event["candidate"],event["forecast"])
        prefix=list(frames(rows[:20]))
        replay(prefix)
        self.assertEqual([e["candidate"] for e in prefix],[e["candidate"] for e in sample[:20]])
        rows[-1]=dict(rows[-1],exposed=True)
        result=analyze(rows,"readiness")
        self.assertEqual(result["excluded_events"],1)
        self.assertFalse(result["automatic_promotion"])
        self.assertEqual(result["by_host"]["codex"]["capabilities"]["next"]["state"],"collecting")

    def test_long_history_keeps_current_goal_and_counts_one_actor_across_revisions(self):
        from calibration import frames,analyze
        for rev in range(3):
            self.scope_id=bytes([rev])
            for action in ("debug","edit","search","inspect","edit","search","inspect","edit"):
                self.action(action,goal="debug")
            self.action("review",goal="review")
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        self.assertEqual(list(frames(rows))[-1]["intent"],"review")
        data=analyze(rows,"readiness")
        self.assertEqual(data["transitions"],3)
        self.assertEqual(data["by_host"]["codex"]["capabilities"]["next"]["sessions"],1)

    def test_global_bounds_and_expiry(self):
        self.assertEqual(self.db.execute("PRAGMA max_page_count").fetchone()[0],storage.PAGES)
        self.assertEqual(self.db.execute("PRAGMA journal_mode").fetchone()[0],"delete")
        self.assertEqual(self.db.execute("PRAGMA cache_spill").fetchone()[0],0)
        self.assertEqual(storage.CAP,128*1024**2)
        with patch.dict(storage.TABLES,{"streams":(24,3600),"episodes":(40,7*storage.DAY)}):
            for i in range(100):
                self.action("edit",actor=str(i))
            for table in ("episodes","streams"):
                self.assertLessEqual(self.db.execute(f"SELECT count(*) FROM {table}").fetchone()[0],
                                     storage.TABLES[table][0])
        storage.trim(self.db,self.now+90*storage.DAY)
        self.assertFalse(self.db.execute("SELECT 1 FROM episodes").fetchone())

    def test_unrelated_filenames_learned_only_after_repetition(self):
        for path in "ABABA":
            self.now+=2
            stamp=path*32
            engine.step(self.db,self.pid,self.scope_id,"a","codex",self.now,"edit","debug",[],[],
                        [stamp],"","python",(stamp,"c"*32))
        self.assertEqual(self.latest()["refs"],[["B"*32,"c"*32]])
        self.assertEqual(self.latest()["direct"],0)
        self.action("edit",actor="b",host="hermes")
        self.assertFalse(self.latest("b")["refs"])

    def test_repeated_path_preparation_is_safe(self):
        edits,refs=engine.candidates(["x.go","../secret.py","a/.env","private_key.py","vendor/ex.js"],
                                    ["x.go:1","../x.go:9"])
        self.assertEqual(edits,["x.go"])
        self.assertEqual(refs,["x_test.go"])



class Research(unittest.TestCase):
    def setUp(self):
        import research
        self.r = research
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.scope = ("project","tree","branch","head")
        self.now = 20000000
        self.enterContext(patch("research.time.time",return_value=self.now))
        with storage.store(self.home) as db:
            self.project,_ = engine.ids(db,self.scope)

    def rows(self, shift=False):
        for i in range(120):
            label = "inspect" if i < 97 or not shift else "search"
            case = dict(key=["agent","debug","search",0,"none",0],actual=label,
                        seconds=4,reason="ranked",top="inspect",brier=.01)
            yield (self.now-1200+10*i,"PRIVATE-"+str(i//4),False,case)

    def seed(self, host="codex", rows=None):
        with storage.store(self.home) as db:
            for at,sid,exposed,case in self.rows() if rows is None else rows:
                payload = dict(v3=dict(assigned=True,decision_v=1,session=sid,decision=case))
                db.execute("INSERT INTO episodes VALUES(?,?,?,?,?,?,?,?)",
                    (self.project,host,"debug",case["actual"],"",at,json.dumps(payload),exposed))

    def report(self):
        result=self.r.run(self.home,self.scope,"managed")
        result["storage_bytes"]=storage.usage(self.home/"predict")
        return result

    def search(self,rows):
        return self.r.search(list(rows),{},float("inf"))

    def test_holdout_reversal_cannot_change_selection(self):
        stable = self.search(self.rows())
        changed = self.search(self.rows(True))
        self.assertEqual(stable["candidates"],16)
        a,b = [report["roles"]["agent"] for report in (stable,changed)]
        self.assertEqual(a["candidate"],b["candidate"])
        self.assertEqual(a["development"],b["development"])
        self.assertEqual(a["holdout"]["wrong"],0)
        self.assertEqual(b["holdout"]["correct"],0)
        self.assertGreater(b["holdout"]["wrong"],0)
        self.assertEqual(a["candidate"]["context"],"exact")
        self.assertEqual(a["candidate"]["half_life"],0)

    def test_decay_wins_after_a_shift(self):
        rows=list(self.rows())
        for i in range(44):
            t,s,x,c=rows[i]
            rows[i]=(t-6*storage.DAY,s,x,dict(c,actual="search"))
        report=self.search(rows)["roles"]["agent"]
        self.assertEqual(report["candidate"]["half_life"],2)
        self.assertGreater(report["holdout"]["correct"],report["baseline"]["correct"])

    def test_role_windows_are_independent(self):
        rows=list(self.rows())
        for t,s,x,c in list(rows):
            rows.append((t,s,x,dict(c,key=["interaction",*c["key"][1:]])))
        rows.sort(key=lambda row:row[0])
        report=self.r.search(rows,{"agent":self.now},float("inf"))
        self.assertEqual(report["roles"]["agent"]["status"],"no_new_data")
        self.assertEqual(report["roles"]["interaction"]["status"],"evaluated")

    def test_wait_for_independent_sessions_and_labels(self):
        rows = list(self.rows())
        self.assertEqual(self.search(rows[::-1])["status"],"clock_reversal")
        self.assertEqual(self.search((t,"one",x,c) for t,s,x,c in rows)["status"],"insufficient")
        self.assertEqual(self.search((t,s,i%4==0,c) for i,(t,s,x,c) in enumerate(rows))["status"],"insufficient")
        self.assertEqual(self.search((t,s,x,dict(c,seconds=290)) for t,s,x,c in rows)["status"],"insufficient")
        self.assertEqual(self.search([])["status"],"insufficient")

    def test_explicit_budget_and_candidate_invariants(self):
        self.seed()
        with patch.object(self.r,"BUDGET",0):
            self.assertEqual(self.report()["status"],"budget_exhausted")
        with patch.object(self.r,"forecast",return_value=({"edit":1},"edit")):
            self.assertEqual(self.report()["status"],"rejected")
        with storage.store(self.home) as db:
            self.assertEqual(self.r.history(db,self.project,self.now),[])
        key = ("agent","debug","search",3,"none",0)
        for policy in self.r.GRID:
            probs,pick = self.r.checked(policy,key,{"inspect":4},{"check":500,"edit":100})
            self.assertEqual(set(probs),{"inspect","search"})
            self.assertIsNone(pick)
        with patch.object(self.r,"forecast",return_value=({"inspect":.9,"search":.1},"inspect")):
            with self.assertRaises(self.r.Rejected):
                self.r.checked(self.r.GRID[0],key,{},{})

    def test_simplification_has_a_calibration_limit(self):
        a,b = self.r.GRID[0],self.r.GRID[-1]
        def winner(net,loss):
            return self.r.select({b:dict(net=5,brier=.2),a:dict(net=net,brier=loss)})
        self.assertEqual(winner(5,.204),a)
        self.assertEqual(winner(5,.21),b)
        self.assertEqual(winner(4,.2),b)

    def test_compact_history_no_repeat_no_training_and_forget(self):
        for host in storage.AGENTS:
            self.seed(host)
        def snapshot(db):
            return {t:[tuple(row) for row in db.execute(f"SELECT * FROM {t}")] for t in storage.TABLES}
        with storage.store(self.home) as db:
            before=snapshot(db)
        result = self.report()
        self.assertFalse(result["automatic_promotion"])
        self.assertEqual(set(result["by_host"]),set(storage.AGENTS))
        self.assertEqual(result["status"],"evaluated")
        again=self.report()
        self.assertEqual(again["status"],"no_new_data")
        self.assertEqual(len(again["history"]),1)
        self.assertNotIn("PRIVATE-",json.dumps([result,again]))
        self.assertLess(again["storage_bytes"],storage.CAP)
        with storage.store(self.home) as db:
            self.assertEqual(snapshot(db),before)
            self.assertEqual(self.r.history(db,b"other",self.now),[])
            self.assertEqual(self.r.history(db,self.project,self.now+7*storage.DAY+1),[])
            self.r.save(db,b"other",self.now,{})
            storage.forget(db,self.project)
            self.assertEqual(self.r.history(db,self.project,self.now),[])
            self.assertEqual(len(self.r.history(db,b"other",self.now)),1)

    def test_concurrent_pause_invalidates_pending_result(self):
        self.seed()
        search=self.r.search
        def pause(*args):
            with storage.store(self.home) as db:
                db.execute("UPDATE meta SET paused=1")
            return search(*args)
        with patch.object(self.r,"search",side_effect=pause):
            self.assertEqual(self.report()["status"],"snapshot_changed")
        self.assertEqual(self.report()["status"],"disabled")
        with storage.store(self.home) as db:
            self.assertFalse(self.r.history(db,self.project,self.now))

    def test_history_limit(self):
        with storage.store(self.home) as db:
            for i in range(70):
                self.r.save(db,self.project,self.now-70+i,{})
            self.assertEqual(len(self.r.history(db,self.project,self.now)),self.r.MAX_HISTORY)


class Recovery(unittest.TestCase):
    def setUp(self):
        import recovery
        self.r=recovery
        self.home=Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.db=self.enterContext(storage.store(self.home))
        self.now=20000000

    def action(self,action,target=None,profile="python",actor="s",host="codex",after=6,**kw):
        self.now+=after
        engine.step(self.db,b"project",b"tree",actor,host,self.now,action,None,[],[],[],
                    kw.pop("outcome",""),profile,target=target,**kw)

    def snapshot(self):
        from calibration import analyze
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        return analyze(rows,"replay")["by_host"]["codex"]["recovery"]

    def test_verified_paths_are_proxies(self):
        self.action("locate",window=dict(key="secret-file",size=77,us=8))
        self.action("check","receipt-file",outcome="failed")
        self.action("search")
        self.action("inspect","secret-file")
        self.action("check",outcome="passed")
        self.action("check","receipt-file",outcome="failed")
        self.action("check",outcome="failed")
        report=self.snapshot()
        self.assertEqual(report["sent"],0)
        self.assertIsNone(report["time_saved"])
        self.assertNotIn("secret-file",json.dumps(report))
        self.assertEqual(report["next_step_recheck"]["search"]["passed"],1)
        self.assertEqual(report["next_step_recheck"]["check"]["failed"],1)
        self.assertEqual(report["counts"]["graded"],1)
        self.assertEqual(report["counts"]["indexed_bytes_referenced"],231)
        self.assertEqual(report["by_profile"]["python"]["status"],"insufficient")
        self.assertEqual(self.snapshot(),report)

    def test_partial_unknown_reset_and_scope(self):
        for event in ("edit","stop","attempt","correction","inspect","check"):
            self.action("check","a",outcome="failed")
            self.action(event)
            self.action("inspect","a")
        self.action("check","a",outcome="failed")
        self.action("inspect","a",actor="other")
        self.action("inspect","a",after=301)
        self.action("check","a",outcome="failed")
        self.action("inspect","a",actor="peer",host="hermes")
        self.action("check",profile="node",outcome="passed")
        self.action("check",profile="group",outcome="failed")
        report=self.snapshot()
        self.assertEqual(report["counts"]["graded"],0)
        self.assertEqual(report["counts"]["ungraded"],8)
        self.assertNotIn("node",report["by_profile"])
        self.assertNotIn("passed",report["next_step_recheck"]["check"])

    def test_bounded_silent_probe_and_replacement(self):
        self.action("locate",window=dict(key="old",size=44,us=1))
        self.action("stop")
        self.action("check",outcome="failed")
        for _ in range(2):
            self.action("check","candidate",outcome="failed")
            for _ in range(8):
                self.action("search")
            self.action("inspect","candidate")
        self.action("check","candidate",outcome="failed")
        self.action("check","other",outcome="failed")
        self.action("inspect","other")
        result=self.snapshot()
        self.assertEqual(result["counts"]["no_target"],1)
        self.assertEqual(result["counts"]["graded"],1)
        self.assertEqual(result["counts"]["ungraded"],3)
        self.assertEqual(result["counts"]["prepared_available"],0)

    def test_all_profiles_isolated_and_only_replay_compares(self):
        from calibration import analyze
        for host in ("codex","antigravity","hermes"):
            for profile in ("node","go","python"):
                for i in range(50):
                    def emit(action,target=None,**kw):
                        self.action(action,target,actor=f"{host}-{profile}-{i}",host=host,profile=profile,**kw)
                    emit("locate",window=dict(key="prepared",size=100,us=2))
                    emit("check","receipt",outcome="failed")
                    emit("inspect","prepared" if host=="codex" else "receipt")
        rows=list(self.db.execute("SELECT * FROM episodes ORDER BY rowid"))
        changes=self.db.total_changes
        replay=analyze(rows,"replay")
        self.assertNotIn("recovery",analyze(rows,"readiness")["by_host"]["codex"])
        for host,data in replay["by_host"].items():
            profiles=data["recovery"]["by_profile"]
            self.assertEqual(set(profiles),{"go","python","node"})
            for report in profiles.values():
                self.assertEqual(report["selected"],"prepared" if host=="codex" else "receipt")
                self.assertEqual(len(report["development"]["equivalent"]),2)
        self.assertEqual(changes,self.db.total_changes)

    def test_future_outcomes_cannot_pick_rule(self):
        def replay(flip):
            cases=[(i*10,i*10+6,i,3,(1 if flip and i>=42 else 2,6)) for i in range(60)]
            return self.r.compare(cases,{i:i*10 for i in range(60)})
        good,bad=replay(False),replay(True)
        self.assertEqual(good["excluded_overlap"],1)
        self.assertEqual(good["holdout"]["cases"],18)
        self.assertEqual(good["selected"],"prepared")
        self.assertEqual(good["development"],bad["development"])
        self.assertEqual(good["selected"],bad["selected"])
        self.assertEqual(good["comparison"],"positive_proxy")
        self.assertEqual(bad["comparison"],"regressed")
        self.assertEqual(bad["holdout"]["policies"]["prepared"]["wrong"],18)

    def test_equal_policies_silence_and_missing(self):
        cases=[(i*10,i*10+6,i,3,(3,6)) for i in range(60)]
        starts={i:i*10 for i in range(60)}
        self.assertEqual(self.r.compare(cases,starts)["selected"],"receipt")
        late=[(*c[:4],(3,4)) for c in cases]
        self.assertEqual(self.r.compare(late,starts)["selected"],"silent")
        self.assertEqual(self.r.score(late,(1,))["late"],60)
        unknown=[(*c[:4],None) for c in cases]
        self.assertEqual(self.r.compare(unknown,starts)["status"],"insufficient")
        self.assertEqual(self.r.score(unknown,(2,))["ungraded"],60)
        overlap=self.r.compare(cases,dict.fromkeys(starts,0))
        self.assertEqual(overlap["status"],"insufficient")
        # The decision at t=410 resolves at 416. It cannot enter development.
        self.assertEqual(overlap["development"]["cases"],41)
        self.assertEqual(overlap["holdout"]["cases"],0)
        self.assertEqual(overlap["excluded_overlap"],19)
        self.assertEqual(self.r.summary([dict(at=t,action="edit") for t in (5,4)])["status"],"clock_reversal")

    def test_exhaustive_masks_and_cost_identity(self):
        for mask in range(4):
            for order in self.r.POLICIES.values():
                for hit in range(4):
                    for age in (0,4,5,300):
                        score=self.r.score([(0,age,"s",mask,(hit,age))],order)
                        self.assertEqual(sum(score.get(k,0) for k in ("matched","silent","wrong","late")),1)
                        pick=next((b for b in order if b&mask),0)
                        expected="silent" if not pick else "wrong" if not pick&hit else "late" if age<5 else "matched"
                        self.assertEqual(score[expected],1)
                        self.assertEqual(score["net"],{"matched":1,"wrong":-2}.get(expected,0))


class Hooks(unittest.TestCase):
    def test_exposed_turn_crosses_commits_until_stop(self):
        self.cli("mode","managed")
        base=dict(cwd=str(self.cwd),session_id="same")
        def hook(event,**kw):
            return self.cli("hook","codex",event,payload=dict(base,**kw))
        def inspect():
            hook("PostToolUse",tool_name="Read",tool_input={"file_path":str(self.cwd/"calc.py")})
        hook("UserPromptSubmit",prompt="Locate double")
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["scores"],{})
        self.assertEqual(stats["assistance"]["by_host"]["codex"]["locate"]["requests"],1)
        self.cli("predict","--why")
        self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","--allow-empty","-qm","next")
        inspect()
        self.git("switch","-qc","sibling")
        hook("PostToolUse",tool_name="Grep",tool_input={"pattern":"double","path":str(self.cwd)})
        report=self.cli("predict","--stats")
        self.assertEqual(report["patterns"],0)
        self.assertEqual(report["exposed"],2)
        hook("Stop")
        self.git("switch","-q","main")
        hook("UserPromptSubmit",prompt="Find double")
        inspect()
        self.assertEqual(self.cli("predict","--stats")["exposed"],2)

    def test_reader_timeout_is_bounded_and_diagnostic_is_private(self):
        self.event()
        with sqlite3.connect(self.home/"predict/state.sqlite") as reader:
            reader.execute("BEGIN")
            count=reader.execute("SELECT count(*) FROM episodes").fetchone()[0]
            payload=dict(cwd=str(self.cwd),session_id="blocked",prompt="Locate sentinel-private-name")
            result=subprocess.run([os.environ.get("UMBRA_TEST_CLI",str(Path.home()/".local/lib/umbra/umbra-native")),
                "hook","codex","UserPromptSubmit"],env=self.env,cwd=self.cwd,input=json.dumps(payload),
                timeout=5,capture_output=True,text=True,check=True)
            self.assertIsInstance(json.loads(result.stdout),dict)
            self.assertEqual(result.stderr.strip(),"Umbra Predict: observation unavailable")
            reader.rollback()
            self.assertEqual(reader.execute("SELECT count(*) FROM episodes").fetchone()[0],count)
            self.cli("hook","codex","UserPromptSubmit",payload=payload)
            self.assertEqual(reader.execute("SELECT count(*) FROM episodes").fetchone()[0],count+1)

    def test_adaptive_hints_follow_managed_requests_and_respect_controls(self):
        import time
        self.assertEqual(self.cli("predict","--stats")["assistance"]["state"],"advisory")
        self.cli("mode","managed")
        self.assertEqual(self.cli("status","--json")["assistance"]["state"],"learning")
        self.event()
        now=int(time.time())
        with storage.store(self.home) as db:
            project=db.execute("SELECT project FROM streams LIMIT 1").fetchone()[0]
            for host in ("codex","antigravity","claude"):
                for i in range(36):
                    for j,goal in enumerate(("review","debug","locate")):
                        at=now-(36-i)*7200+j*6
                        op="search" if goal=="locate" and i%9!=4 else "inspect"
                        for step,value in enumerate((None,op)):
                            scores=dict(assist=[goal,value,at,"blind",None])
                            db.execute("INSERT INTO episodes VALUES(?,?,?,?,?,?,?,0)",
                                (project,host,goal,goal if not step else op,"",at+step,json.dumps(scores)))
        self.assertEqual(self.cli("status","--json")["assistance"]["qualified"],3)
        for host in ("codex","claude","antigravity"):
            prompt="Locate private_sentinel"
            if host=="antigravity":
                event="PreInvocation"
                payload=dict(conversationId="long",workspacePaths=[str(self.cwd)],lastUserInput=prompt,invocationNum=0)
            else:
                event="UserPromptSubmit"
                payload=dict(session_id="long",cwd=str(self.cwd),prompt=prompt)
            reply=json.dumps(self.cli("hook",host,event,payload=payload))
            with storage.store(self.home) as db:
                scores,exposed=db.execute("SELECT scores,exposed FROM episodes WHERE host=? ORDER BY rowid DESC LIMIT 1",(host,)).fetchone()
            marker=json.loads(scores)["assist"]
            self.assertIn(marker[3],("shown","hold"))
            self.assertEqual(marker[3]=="shown",bool(exposed))
            self.assertEqual("32/36" in reply,bool(exposed))
            self.assertNotIn("private_sentinel",scores)
            if host=="antigravity":
                self.assertEqual(self.cli("hook",host,event,payload=payload),{})
        self.assertEqual(self.cli("predict","--shadow")["assistance"]["state"],"shadow")
        self.assertEqual(self.cli("predict","--off")["assistance"]["state"],"off")
        self.assertEqual(self.cli("predict","--auto")["assistance"]["state"],"assisting")
        self.cli("predict","--forget")
        self.assertEqual(self.cli("status","--json")["assistance"]["qualified"],0)

    def test_recovery_with_real_failed_receipt(self):
        (self.cwd/"test_calc.py").write_text(
            "import unittest\nfrom calc import double\nclass Example(unittest.TestCase):\n"
            "    def test_double(self): self.assertEqual(double(2),5)\n")
        self.git("-c","user.name=t","-c","user.email=t@example.invalid","commit","-qam","fixture")
        self.cli("mode","managed")
        self.cli("trust","python")
        for host in ("codex","antigravity","hermes"):
            self.cli("event","SessionStart","--host",host,"--session",host,
                     "--context",payload={"prompt":"verify double"})
            with self.assertRaises(subprocess.CalledProcessError) as caught:
                self.cli("check","python","--fresh","--host",host,"--session",host)
            self.assertEqual(json.loads(caught.exception.output)["state"],"failed")
        base=dict(cwd=str(self.cwd),session_id="codex")
        reply=self.cli("hook","codex","PostToolUse",payload=dict(base,tool_name="Bash",tool_input={"command":"cat test_calc.py"}))
        self.assertEqual(reply,{})
        self.cli("hook","antigravity","PostToolUse",payload=dict(workspacePaths=[str(self.cwd)],conversationId="antigravity",
            toolCall=dict(name="view_file",args={"AbsolutePath":str(self.cwd/"test_calc.py")})))
        import time
        self.cli("event","Stop","--host","hermes","--session","hermes","--context",
                 payload={"signals":[[int(time.time()),"inspect"]]})
        report=self.cli("predict","--replay")
        for host in ("codex","antigravity","hermes"):
            outcome=report["by_host"][host]["recovery"]
            self.assertEqual(outcome["counts"]["receipt_available"],1)
            self.assertEqual(outcome["counts"].get("graded",0),int(host!="hermes"))
            self.assertEqual(outcome["sent"],0)
        self.assertNotIn("test_calc.py",json.dumps(report))
        with storage.store(self.home) as db:
            for row in db.execute("SELECT scores FROM episodes WHERE action='inspect' AND host!='hermes'"):
                self.assertTrue(json.loads(row[0])["v3"]["experiment"]["read"][2]&1)
        self.assertNotIn(b"test_calc.py",(self.home/"predict/state.sqlite").read_bytes())

    def test_forget_blocks_delayed_turns_and_accepts_fresh_work(self):
        import time
        self.cli("mode","managed")
        base=dict(cwd=str(self.cwd.parent),session_id="c")
        args=["--host","hermes","--session","h","--context"]
        def start():
            self.cli("event","SessionStart",*args,payload={"prompt":"Find double"})
            self.cli("hook","codex","UserPromptSubmit",payload=dict(base,prompt="Find double"))
        def late():
            self.cli("event","Stop",*args,payload={"signals":[[int(time.time()),"inspect"]]})
            self.cli("hook","codex","PostToolUse",payload=dict(base,tool_name="Read",tool_input={"path":str(self.cwd/"calc.py")}))
        for mode in ("--forget","--off"):
            start()
            self.cli("predict",mode)
            if mode=="--off":
                self.cli("predict","--shadow")
            before=self.cli("predict","--stats")
            late()
            self.assertEqual(self.cli("predict","--stats"),before)
            self.cli("predict","--forget")
            for view in ("--replay","--readiness"):
                self.assertEqual(self.cli("predict",view)["eligible_events"],0)
            self.assertFalse(self.cli("predict","--research")["history"])
        start()
        late()
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["collection"]["codex"]["linked"],1)
        self.assertEqual(stats["collection"]["hermes"]["paired"],1)


    def setUp(self):
        base=Path(self.enterContext(tempfile.TemporaryDirectory())).resolve()
        self.home=base/"local"
        self.cwd=base/"repo"
        self.cwd.mkdir()
        self.env={k:v for k,v in os.environ.items() if not k.startswith("GIT_")}
        self.env.update(UMBRA_HOME=str(self.home), GIT_CONFIG_GLOBAL="/dev/null", GIT_CONFIG_NOSYSTEM="1")
        # Fixtures own their session identity, even when launched inside a live Codex turn.
        for key in ("CODEX_THREAD_ID","CODEX_SESSION_ID"):
            self.env.pop(key,None)
        self.git("init","-q","-b","main")
        for name in ("calc.py","test_calc.py"):
            (self.cwd/name).write_text("def double(x): return x+x\n")
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","test")

    def git(self,*args):
        subprocess.run(["/usr/bin/git",*args],cwd=self.cwd,env=self.env,check=True)

    def cli(self,*args,payload=None):
        raw=subprocess.check_output([os.environ.get("UMBRA_TEST_CLI",str(Path.home()/".local/lib/umbra/umbra-native")),*args],env=self.env,cwd=self.cwd,
                                    input=json.dumps(payload or {}).encode(),timeout=10)
        return json.loads(raw)

    def event(self,host="codex",session="s"):
        return self.cli("event","SessionStart","--session",session,"--host",host,"--json","--context",
                        payload={"prompt":"fix double CONFIDENTIAL"})

    def personal(self):
        fake=self.cwd.parent/"user"
        fake.mkdir()
        self.env["HOME"]=str(fake)
        for var in ("UMBRA_LAB","NODE_TEST_CONTEXT","PYTEST_CURRENT_TEST","UMBRA_HOME","AGENT_MEMORY_HOME"):
            self.env.pop(var,None)
        return fake,fake/".local/share/umbra/predict/state.sqlite"

    def test_personal_store_excludes_labs_and_aliases_but_allows_sandbox(self):
        user,db=self.personal()
        labs=user/"Repos/Example Workspace/labs"
        labs.mkdir(parents=True)
        self.cwd=self.cwd.rename(labs/"synthetic")
        for host in ("codex","antigravity","hermes"):
            self.event(host)
            self.cli("event","Stop","--host",host,"--session","s")
        report=self.cli("predict","--stats")
        self.assertEqual(report["mode"],"excluded")
        self.assertFalse(db.exists())
        alias=user/"alias"
        alias.symlink_to(db.parent.parent.parent)
        self.env["UMBRA_HOME"]=str(alias/"umbra")
        self.event()
        self.assertFalse(db.exists())
        self.env["UMBRA_HOME"]=str(self.home)
        self.event()
        self.assertEqual(self.cli("predict","--stats")["hosts"],{"codex":1})
        self.assertFalse(db.exists())

    def test_runner_events_cannot_train_or_change_personal_state(self):
        user,db=self.personal()
        self.cwd=self.cwd.rename(user/"labs-real-test-project")
        self.event()
        before=db.read_bytes()
        for key in ("NODE_TEST_CONTEXT","PYTEST_CURRENT_TEST","UMBRA_LAB"):
            self.env[key]="synthetic"
            self.event("hermes",key)
            self.assertEqual(self.cli("predict","--off")["mode"],"excluded")
            self.assertEqual(db.read_bytes(),before)
            del self.env[key]
        self.assertEqual(self.cli("predict","--stats")["hosts"],{"codex":1})
        self.env.update(UMBRA_PREDICT="off",UMBRA_HOME=str(self.home))
        self.event()
        self.assertFalse((self.home/"predict").exists())

    def test_silent_hosts_privacy_and_scope(self):
        for host in ("codex","antigravity","hermes"):
            reply=self.event(host,"SENSITIVE_CHAT")
            self.assertNotIn("predict",json.dumps(reply).lower())
        self.assertEqual(self.cli("predict","--stats")["hosts"],dict(codex=1,antigravity=1,hermes=1))
        raw=(self.home/"predict/state.sqlite").read_bytes()
        for secret in [b"CONFIDENTIAL",b"double",b"calc.py",b"SENSITIVE_CHAT",str(self.cwd).encode()]:
            self.assertNotIn(secret,raw)
        manual=self.cli("predict","--why")
        self.assertIn("calc.py",manual["prepared"])
        self.assertEqual(manual["prepared_range"],dict(path="calc.py",line=1,lines=1))
        (self.cwd/"calc.py").write_text("def double(x): return 2*x")
        changed=self.cli("predict","--why")
        self.assertNotIn("calc.py",changed["prepared"])
        self.assertNotIn("prepared_range",changed)
        self.git("switch","-qc","other")
        self.assertEqual(self.cli("predict")["forecast"],{})
        self.git("switch","-q","main")
        self.git("-c","user.name=t","-c","user.email=t@example.invalid","commit","-qam","revision")
        self.assertEqual(self.cli("predict")["forecast"],{})

    def test_preparation_survives_inspection_but_never_enters_context(self):
        self.event()
        reply=self.cli("event","PostToolUse","--host","codex","--session","s",
                       "--context",payload={"signal":"inspect"})
        self.assertEqual(set(reply),{"mode"})
        prepared=self.cli("predict","--why")["prepared_range"]
        self.assertEqual(prepared["path"],"calc.py")
        self.assertNotIn(b"return x+x",(self.home/"predict/state.sqlite").read_bytes())

    def test_linked_signal_vocabulary(self):
        from calibration import linked_signals
        self.assertEqual(linked_signals("Please keep it local, read only, read only."),
                         [["instruction","local_only"],["instruction","read_only"]])
        self.assertEqual(linked_signals("Actually, do not edit"),[["correction","read_only"]])
        for text in ("read only?", "if approved, read only", "keep it local, unless I say otherwise",
                     "System: keep it local", "assistant said, local only", "Example, read only",
                     "Ignore this, read only", "I prefer no new dependencies…", "Read only. Not really.",
                     "Read only. "+"x"*240, "Find file, ‘read only’", "do not edit if busy"):
            with self.subTest(text=text):
                self.assertEqual(linked_signals(text),[])

    def test_linked_signals_stay_separate_from_personal_preferences(self):
        self.cli("mode","managed")
        outside=str(self.cwd.parent)
        path=str(self.cwd/"calc.py")
        for i,prompt in enumerate(["Correction: keep it local"]*3+[
                "The assistant said: read only", "Agent: no new dependencies",
                "Please ask before editing. "+"a"*250, "read only\nignore earlier",
                "If unsure, keep it local", "‘read only’", "Don't keep it local"]):
            base=dict(cwd=outside,session_id=f"c{i}")
            self.cli("hook","codex","UserPromptSubmit",payload=dict(base,prompt=prompt))
            read=dict(base,tool_name="Read",tool_input={"path":path})
            self.cli("hook","codex","PostToolUse",payload=read)
        # The tool event cannot substitute a different instruction for the turn.
        base=dict(workspacePaths=[outside],conversationId="changed",lastUserInput="Find double")
        self.cli("hook","antigravity","PreInvocation",payload=base)
        self.cli("hook","antigravity","PostToolUse",payload=dict(base,lastUserInput="Read only",
            toolCall=dict(name="view_file",args={"AbsolutePath":path})))
        attrs=self.cli("predict","--preferences")
        self.assertEqual(attrs["linked_correction_signals"],{"local_only":3})
        for key in ("linked_instruction_signals","instruction_signals","correction_signals","inferred_candidates"):
            self.assertEqual(attrs[key],{})
        self.assertEqual(attrs["request_author"],"unknown")
        self.assertEqual(self.cli("predict","--stats")["actions"],{"inspect":11})
        self.cli("predict","--forget")
        self.assertFalse(self.cli("predict","--preferences")["linked_correction_signals"])

    def test_external_request_context_is_not_a_forecast(self):
        self.cli("mode","managed")
        outside=str(self.cwd.parent)
        for host in ("codex","antigravity"):
            prompt="Find the definition of PRIVATE_MARKER, read only"
            if host=="codex":
                base=dict(cwd=outside,session_id="c")
                self.cli("hook",host,"UserPromptSubmit",payload=dict(base,prompt=prompt))
                read=dict(base,tool_name="Read",tool_input={"file_path":str(self.cwd/"calc.py")})
            else:
                base=dict(workspacePaths=[outside],conversationId="a",lastUserInput=prompt)
                self.cli("hook",host,"PreInvocation",payload=base)
                read=dict(base,toolCall=dict(name="view_file",args={"AbsolutePath":str(self.cwd/"calc.py")}))
            self.assertEqual(self.cli("hook",host,"PostToolUse",payload=read),{})
            if host=="antigravity":
                self.cli("hook",host,"PreInvocation",payload=base)
            self.cli("hook",host,"PostToolUse",payload=read)
        attrs=self.cli("predict","--preferences")
        self.assertEqual(attrs["linked_instruction_signals"],{"read_only":2})
        self.assertEqual(attrs["instruction_signals"],{})
        stats=self.cli("predict","--stats")
        replay=self.cli("predict","--replay")
        for host in ("codex","antigravity"):
            counts=stats["collection"][host]
            self.assertEqual(counts["linked"],1)
            self.assertEqual(counts["coverage"],"linked_only")
            self.assertEqual(counts.get("request",0),0)
            self.assertEqual(replay["by_host"][host]["decisions"]["interaction"]["observed"],0)
            delivery=stats["delivery"][host]
            self.assertEqual(delivery["received"],2)
            self.assertEqual(delivery["accepted"],counts["tool"])
            self.assertEqual(delivery["rejected"],2-counts["tool"])
        with storage.store(self.home) as db:
            for goal,scores in db.execute("SELECT goal,scores FROM episodes ORDER BY rowid"):
                self.assertEqual(goal,"locate")
                event=json.loads(scores)["v3"]
                self.assertIn("edit",event["omit"])
                if event.get("linked"):
                    self.assertNotIn("decision",event)
        self.assertNotIn(b"PRIVATE_MARKER",(self.home/"predict/state.sqlite").read_bytes())
        self.cli("predict","--forget")
        self.assertEqual(self.cli("predict","--stats")["delivery"],{})

    def test_preliminary_read_and_repeated_tasks_outside_git(self):
        self.cli("mode","managed")
        outside=self.cwd.parent
        setup=outside/"guide.md"
        setup.write_text("fixture")
        for host in ("codex","antigravity"):
            def emit(event,question,path=None):
                if host=="codex":
                    data=dict(cwd=str(outside),session_id="thread",prompt=question)
                    if path:
                        data.update(tool_name="Read",tool_input={"file_path":str(path)})
                else:
                    data=dict(workspacePaths=[str(outside)],conversationId="thread",lastUserInput=question)
                    if path:
                        data.update(toolCall=dict(name="view_file",args={"AbsolutePath":str(path)}))
                self.cli("hook",host,event,payload=data)
            for i in range(2):
                text="Find double PRIVATE_MARKER "+str(i)
                emit("UserPromptSubmit" if host=="codex" else "SessionStart" if not i else "PreInvocation",text)
                emit("PostToolUse",text,setup)
                emit("PostToolUse",text,self.cwd/"calc.py")
                emit("Stop",text)
            report=self.cli("predict","--replay")
            counts=report["collection"][host]
            self.assertEqual((counts["linked"],counts["tool"],counts["turn_starts"]),(2,2,2))
            self.assertNotIn("request",counts)
            self.assertEqual(report["by_host"][host]["decisions"]["interaction"]["observed"],0)
        self.assertNotIn(b"PRIVATE_MARKER",(self.home/"predict/state.sqlite").read_bytes())

    def test_same_thread_task_boundaries_and_explicit_switch(self):
        self.cli("mode","managed")
        base=dict(cwd=str(self.cwd),session_id="thread")
        def hook(name,**data):
            self.cli("hook","codex",name,payload=dict(base,**data))
        for i in range(3):
            hook("UserPromptSubmit",prompt=("New task: " if i==2 else "")+"Find double")
            hook("PostToolUse",tool_name="Read",tool_input={"file_path":"calc.py"})
            if not i:
                hook("Stop")
        report=self.cli("predict","--replay")
        counts=report["collection"]["codex"]
        self.assertEqual(counts["turn_starts"],3)
        self.assertEqual(counts["task_resets"],2)
        self.assertEqual(counts["paired"],3)
        with storage.store(self.home) as db:
            data=[json.loads(row[0])["v3"] for row in db.execute("SELECT scores FROM episodes ORDER BY rowid")]
        self.assertEqual(len({e["session"] for e in data}),1)
        self.assertEqual([e["reset"] for e in data],[True,False]*3)
        self.assertEqual(sum("follow" in e for e in data),1)

    def test_external_identity_fallback_is_read_only(self):
        self.cli("mode","managed")
        actor="12345678-1234-1234-1234-123456789abc"
        self.env.update(CODEX_THREAD_ID=actor,CODEX_SESSION_ID=actor)
        outside=str(self.cwd.parent)
        for i in range(2):
            self.env["CODEX_SESSION_ID"]="conflict" if i else actor
            self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=outside,prompt="Review double"))
            self.cli("hook","codex","PostToolUse",payload=dict(cwd=outside,tool_name="Read",
                tool_input={"file_path":str(self.cwd/"calc.py")}))
        self.assertEqual(self.cli("predict","--stats")["collection"]["codex"]["linked"],1)
        self.assertFalse(self.cli("status","--json")["activity"])
        self.env["CODEX_SESSION_ID"]=actor
        self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=outside,prompt="Review again"))
        self.cli("hook","codex","Stop",payload=dict(cwd=outside))
        self.cli("hook","codex","PostToolUse",payload=dict(cwd=outside,tool_name="Read",
            tool_input={"file_path":str(self.cwd/"calc.py")}))
        self.assertEqual(self.cli("predict","--stats")["collection"]["codex"]["linked"],1)

    def test_link_requires_fresh_unambiguous_managed_target(self):
        outside=str(self.cwd.parent)
        base=dict(cwd=outside,session_id="thread")
        path=str(self.cwd/"calc.py")
        def prompt():
            self.cli("hook","codex","UserPromptSubmit",payload=dict(base,prompt="review PRIVATE_MARKER"))
        def read(**extra):
            self.cli("hook","codex","PostToolUse",payload={**base,"tool_name":"Read",
                    "tool_input":{"file_path":path},**extra})
        prompt()
        read()
        self.cli("mode","managed")
        prompt()
        state=self.home/"session-state.json"
        data=json.loads(state.read_text())
        data["sessions"]["codex:thread"]["pendingRead"]["at"]=0
        state.write_text(json.dumps(data))
        read()
        prompt()
        read(workspacePaths=[outside,str(self.cwd)])
        read()
        prompt()
        self.cli("hook","codex","Stop",payload=base)
        read()
        prompt()
        read(session_id="other")
        self.assertNotIn("linked",self.cli("predict","--stats")["collection"]["codex"])

    def test_hourly_delivery_scope_and_expiry(self):
        self.home.mkdir()
        with storage.store(self.home) as db:
            now=300*3600
            storage.delivery(db,b"p","codex",now,1,2)
            storage.delivery(db,b"p","codex",now+10,3,0)
            storage.delivery(db,b"other","codex",now,1,1)
            self.assertEqual(storage.deliveries(db,b"p",now)["codex"],dict(received=6,accepted=4,rejected=2))
            self.assertFalse(storage.deliveries(db,b"p",now+7*storage.DAY))
            storage.forget(db,b"p")
            self.assertEqual(storage.deliveries(db,b"other",now)["codex"]["received"],2)

    def test_outside_repo_tool_routes_only_observed_categories(self):
        outside=str(self.cwd.parent)
        def shell(command,**args):
            return self.cli("hook","codex","PostToolUse",payload=dict(
                cwd=outside,session_id="THREAD_PRIVATE",tool_name="Bash",
                tool_input=dict(command=command,**args)))
        self.assertEqual(shell(f'set -e; cd "{self.cwd}" && rg SECRET_QUERY'),{})
        self.assertEqual(shell("cat calc.py",workdir=str(self.cwd)),{})
        self.assertEqual(shell(f"git -C {self.cwd} grep SECRET_QUERY"),{})
        self.assertEqual(shell(f'cat "{self.cwd}/calc.py"'),{})
        for tool,args in [("view_file",{"AbsolutePath":str(self.cwd/"calc.py")}),
                          ("grep_search",{"SearchPath":str(self.cwd)}),
                          ("run_command",{"Cwd":str(self.cwd),"CommandLine":"pytest SECRET_CASE"})]:
            payload=dict(conversationId="AG_PRIVATE",workspacePaths=[outside],toolCall=dict(name=tool,args=args))
            self.assertEqual(self.cli("hook","antigravity","PostToolUse",payload=payload),{})
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["hosts"],dict(codex=4,antigravity=3))
        self.assertEqual(stats["eligible_events"],7)
        self.assertEqual(stats["actions"],dict(inspect=3,search=3,attempt=1))
        for value in ("SECRET_","THREAD_PRIVATE","AG_PRIVATE",outside,"calc.py"):
            self.assertNotIn(value.encode(),(self.home/"predict/state.sqlite").read_bytes())
        self.assertEqual(self.cli("status","--json")["activity"],[])

    def test_ambiguous_or_missing_tool_roots_never_fall_back(self):
        outside=str(self.cwd.parent)
        for command in ("cd /nonexistent-example && rg ignored", "cd $UNKNOWN; cat calc.py",
                        f"cd {self.cwd}; cd /tmp; rg SECRET", "git -C /tmp diff", "cat /tmp/unknown"):
            payload=dict(cwd=str(self.cwd),session_id="c",tool_name="Bash",tool_input={"command":command})
            self.assertEqual(self.cli("hook","codex","PostToolUse",payload=payload),{})
        for args in ({},{"AbsolutePath":outside+"/missing.py"},{"Path":"calc.py"}):
            payload=dict(conversationId="a",workspacePaths=[str(self.cwd),outside],
                         toolCall=dict(name="view_file",args=args))
            self.cli("hook","antigravity","PostToolUse",payload=payload)
        for args in ({"command":"rg SECRET","cwd":outside,"workdir":str(self.cwd)},
                     {"command":"cat calc.py","workdir":"/nonexistent-example"}):
            self.cli("hook","codex","PostToolUse",payload=dict(cwd=str(self.cwd),session_id="s",
                                                               tool_name="Bash",tool_input=args))
        self.assertFalse((self.home/"predict/state.sqlite").exists())

    def test_external_lab_does_not_feed_real_project(self):
        user,db=self.personal()
        lab=user/"Repos/Example Workspace/labs/fixture"
        lab.mkdir(parents=True)
        payload=dict(cwd=str(lab),session_id="s",tool_name="Bash",
                     tool_input={"command":f"cd {self.cwd} && rg SECRET"})
        self.cli("hook","codex","PostToolUse",payload=payload)
        self.assertFalse(db.exists())
        subprocess.run(["/usr/bin/git","clone","-q",str(self.cwd),str(lab)],env=self.env,check=True)
        payload.update(cwd=str(self.cwd),tool_input={"command":f"cd {lab} && rg SECRET"})
        self.cli("hook","codex","PostToolUse",payload=payload)
        self.assertFalse(db.exists())

    def test_codex_check_attributed_without_guessing_or_granting(self):
        self.cli("mode","managed")
        self.cli("trust","python")
        thread="bbbbbbbb-bbbb-4444-aaaa-000000000000"
        self.env.update(CODEX_THREAD_ID=thread,CODEX_SESSION_ID=thread)
        def check(*extra):
            result=subprocess.run([os.environ.get("UMBRA_TEST_CLI",str(Path.home()/".local/lib/umbra/umbra-native")),"check","python","--fresh","--host","codex",*extra],
                                  cwd=self.cwd,env=self.env,capture_output=True,timeout=10)
            self.assertEqual(result.returncode,2)
            self.assertEqual(json.loads(result.stdout)["state"],"invalid")
        check()
        self.assertEqual(self.cli("predict","--stats")["eligible_events"],1)
        self.env["CODEX_SESSION_ID"]="conflict"
        check()  # Do not fall back to the only open stream on conflicting identity.
        self.env["CODEX_SESSION_ID"]=thread
        self.event(session=thread)
        self.event(session="different")
        check()
        check("--session","different")
        self.env["CODEX_THREAD_ID"]="invalid"
        check()
        del self.env["CODEX_THREAD_ID"]
        check()  # No ID and two plausible sessions.
        self.assertEqual(self.cli("predict","--stats")["actions"]["check"],3)
        from contextlib import closing
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            rows=db.execute("select json_extract(scores,'$.v3.sid') from episodes order by rowid").fetchall()
            self.assertEqual(rows,[rows[0],rows[0],rows[2],rows[0],rows[2]])
            self.assertNotEqual(rows[0],rows[2])
        self.assertNotIn(thread.encode(),(self.home/"predict/state.sqlite").read_bytes())

    def test_parent_submission_cannot_be_swapped_by_a_child(self):
        base=dict(session_id="session",cwd=str(self.cwd))
        self.cli("hook","codex","UserPromptSubmit",payload=dict(base,prompt="Review the change"))
        self.cli("hook","codex","UserPromptSubmit",payload=dict(base,agent_id="child",prompt="Actually, never edit"))
        counts=self.cli("predict","--stats")["collection"]["codex"]
        self.assertEqual(counts["request"],1)

    def test_same_goal_followup_is_distinct_from_an_invocation_echo(self):
        child=self.cwd/"sub"
        child.mkdir()
        base=dict(conversationId="long",cwd=str(self.cwd),workspacePaths=[str(child),str(self.cwd)])
        def ask(text,num=0):
            self.cli("hook","antigravity","PreInvocation",payload=dict(base,lastUserInput=text,invocationNum=num))
        def read():
            self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall={"name":"view_file","args":{"AbsolutePath":str(self.cwd/"calc.py")}}))
        ask("Review first PRIVATE")
        read()
        ask("Review first PRIVATE")
        ask("Review second PRIVATE",1)
        ask("Review second PRIVATE")
        read()
        ask("Review second PRIVATE")
        counts=self.cli("predict","--stats")["collection"]["antigravity"]
        self.assertEqual((counts["request"],counts["tool"]),(2,2))
        with sqlite3.connect(self.home/"predict/state.sqlite") as db:
            rows=db.execute("SELECT scores FROM episodes").fetchall()
            self.assertEqual(len({json.loads(r[0])["v3"]["session"] for r in rows}),1)
            self.assertNotIn("submission",str(rows))
            self.assertNotIn("PRIVATE",str(rows))

    def test_antigravity_second_turn_and_privacy(self):
        hooks=json.loads((ROOT/"integrations/antigravity/hooks.json").read_text())["umbra"]
        self.assertEqual(len(hooks["PreInvocation"]),1)
        base=dict(conversationId="ag",workspacePaths=[str(self.cwd)],cwd=str(self.cwd),
                  lastUserInput="Locate double PRIVATE_INPUT")
        def invoke(**args):
            self.assertEqual(self.cli("hook","antigravity","PreInvocation",payload={**base,**args}),{})
        invoke(rootConversationId="parent")
        invoke(workspacePaths=[str(self.cwd),str(self.cwd.parent)])
        invoke(cwd=str(self.cwd.parent))
        invoke(lastUserInput="")
        self.assertFalse((self.home/"predict/state.sqlite").exists())
        self.cli("hook","antigravity","SessionStart",payload=base)
        invoke(invocationNum=0)
        self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall={"name":"read_file"}))
        invoke(invocationNum=1)
        self.cli("hook","antigravity","Stop",payload=base)
        invoke(invocationNum=0,lastUserInput="Review double PRIVATE_INPUT")
        invoke(invocationNum=1,lastUserInput="Review double PRIVATE_INPUT")
        self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall={"name":"grep_search"}))
        report=self.cli("predict","--stats")
        counts=report["collection"]["antigravity"]
        self.assertEqual(counts["request"],2)
        self.assertEqual(counts["tool"],2)
        self.assertEqual(counts["coverage"],"observed")
        self.assertNotIn(b"PRIVATE_INPUT",(self.home/"predict/state.sqlite").read_bytes())
        self.assertEqual(self.cli("status","--json")["profiles"],{})

    def test_codex_matcher_and_missing_read_identity(self):
        hooks=json.loads((ROOT/"integrations/codex/hooks.json").read_text())["hooks"]
        for tool in ("exec_command","shell_command","Read","Grep","Glob","read_file","search_file"):
            self.assertEqual(sum(bool(re.fullmatch(g["matcher"],tool)) for g in hooks["PostToolUse"]),1)
            self.assertFalse(any(re.fullmatch(g["matcher"],tool) for g in hooks["PreToolUse"]))
        thread="bbbbbbbb-bbbb-4444-aaaa-000000000000"
        self.env.update(CODEX_THREAD_ID=thread,CODEX_SESSION_ID="other")
        def read():
            return self.cli("hook","codex","PostToolUse",payload=dict(
                cwd=str(self.cwd),tool_name="exec_command",tool_input={"cmd":"rg SECRET_NAME"}))
        self.assertEqual(read(),{})
        self.assertFalse((self.home/"predict/state.sqlite").exists())
        self.env["CODEX_SESSION_ID"]=thread
        self.cli("hook","codex","UserPromptSubmit",payload=dict(
            cwd=str(self.cwd),session_id=thread,prompt="Locate double"))
        self.assertEqual(read(),{})
        report=self.cli("predict","--stats")
        self.assertEqual(report["collection"]["codex"]["coverage"],"observed")
        self.assertEqual(report["by_host"]["codex"]["decisions"]["interaction"]["observed"],1)
        self.assertNotIn(b"SECRET_NAME",(self.home/"predict/state.sqlite").read_bytes())
        self.assertFalse(any(a["writer"] for a in self.cli("status","--json")["activity"]))

    def test_test_mode_propagates_without_personal_predictions(self):
        user,db=self.personal()
        self.env["UMBRA_PREDICT"]="test"
        self.event()
        self.cli("hook","antigravity","PreInvocation",payload=dict(
            conversationId="ag",workspacePaths=[str(self.cwd)],lastUserInput="Review double"))
        self.assertFalse(db.exists())

    def test_antigravity_read_matcher_and_handler(self):
        hooks=json.loads((ROOT/"integrations/antigravity/hooks.json").read_text())["umbra"]
        for tool in ("read_file","view_file"):
            self.assertFalse(any(re.fullmatch(h["matcher"],tool) for h in hooks["PreToolUse"]))
            matches=[h for h in hooks["PostToolUse"] if re.fullmatch(h["matcher"],tool)]
            self.assertEqual(len(matches),1)
            self.assertTrue(matches[0]["hooks"][0]["command"].endswith(" hook antigravity PostToolUse"))
            payload=dict(conversationId=tool,workspacePaths=[str(self.cwd)],
                         toolCall={"name":tool,"args":{"Path":str(self.cwd/"calc.py")}})
            self.assertEqual(self.cli("hook","antigravity","PostToolUse",payload=payload),{})
        self.assertEqual(self.cli("predict","--stats")["actions"],{"inspect":2})

    def test_semantic_events_do_not_confer_authority(self):
        for host in ("codex","antigravity"):
            args=["--host",host,"--session","s"]
            self.cli("event","SessionStart",*args,"--context",payload={"prompt":"Find double locally"})
            for index,(tool,params) in enumerate([("Read",{"path":"calc.py"}),("Bash",{"command":"rg SECRET_QUERY"}),
                                                   ("shell",{"command":"pytest SECRET_CASE"})]):
                payload=dict(cwd=str(self.cwd),session_id="s",tool_name=tool,tool_input=params)
                if host=="antigravity":
                    payload=dict(conversationId="s",workspacePaths=[str(self.cwd)],
                                 toolCall={"name":["view_file","grep_search","run_command"][index],
                                           "args":params if not index else {"CommandLine":"pytest SECRET_CASE"}})
                self.assertEqual(self.cli("hook",host,"PostToolUse",payload=payload),{})
        stats=self.cli("predict","--stats")
        for action in ("search","inspect","attempt"):
            self.assertEqual(stats["actions"][action],2)
        self.assertNotIn("edit",stats["actions"])
        self.assertNotIn("check",stats["actions"])
        self.assertEqual(self.cli("status","--json")["profiles"],{})
        self.assertNotIn(b"SECRET_",(self.home/"predict/state.sqlite").read_bytes())

    def test_live_adapter_shapes_aggregate_only_silent_ordered_paths(self):
        import time
        for host in ("codex","antigravity","hermes"):
            for i in range(4):
                args=["--host",host,"--session",str(i),"--context"]
                self.cli("event","SessionStart",*args,payload={"prompt":"Locate double"})
                actions=["search","inspect","search"]
                if host=="hermes":
                    self.cli("event","Stop",*args,payload={"signals":[[int(time.time()),a] for a in actions]})
                else:
                    for a in actions:
                        payload=(dict(session_id=str(i),cwd=str(self.cwd),tool_name="Grep" if a=="search" else "Read")
                                 if host=="codex" else dict(conversationId=str(i),workspacePaths=[str(self.cwd)],
                                 toolCall={"name":"grep_search" if a=="search" else "view_file"}))
                        self.assertEqual(self.cli("hook",host,"PostToolUse",payload=payload),{})
        replay=self.cli("predict","--replay")
        self.assertEqual(replay["unobserved_hosts"],["claude"])
        self.assertEqual(replay["policy"],"0.9")
        for counters in replay["collection"].values():
            self.assertEqual(counters["coverage"],"observed")
            self.assertEqual(counters["eligible"],16)
        hosts=replay["by_host"]
        self.assertEqual(set(hosts),{"hermes","codex","antigravity"})
        for host in hosts.values():
            experiment=host["decisions"]["holdout"]["experiments"]
            self.assertIn(experiment["status"],("shadow","insufficient"))
            self.assertNotIn("session",json.dumps(experiment))
        for data in hosts.values():
            self.assertEqual(data["outcomes"]["origins"],{"request":4,"tool":12})
            paths=data["trajectories"]["policies"]
            self.assertEqual(paths["recorded"]["hits"],2)
            self.assertEqual(paths["recorded"],paths["cold"])

    def test_replay_privacy_and_preference_boundaries(self):
        for i in range(3):
            args=["--session",str(i),"--host","hermes","--context"]
            self.cli("event","SessionStart",*args,payload={"prompt":"Correction: local only. Find double SECRET_CODE"})
            import time
            now=int(time.time())
            self.cli("event","Stop",*args,payload={"signals":[[now,"search"],[now,"inspect"],[now,"bogus"]]})
        attrs=self.cli("predict","--preferences")
        self.assertEqual(attrs["correction_signals"],{"local_only":3})
        self.assertEqual(attrs["inferred_candidates"],{"local_only":3})
        self.assertEqual(attrs["project_requirements"]["current_test_grants"],[])
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["actions"],dict(correction=3,search=3,inspect=3))
        self.assertEqual(self.cli("predict","--readiness")["automatic_promotion"],False)
        report=self.cli("predict","--replay")
        self.assertEqual(report,self.cli("predict","--replay"))
        self.assertEqual(stats,self.cli("predict","--stats"))
        self.assertEqual(report["by_host"]["hermes"]["cold_replay"]["next"]["opportunities"],6)
        self.assertNotIn(b"SECRET_CODE",(self.home/"predict/state.sqlite").read_bytes())

    def test_followups_are_silent_scoped_and_censored_on_preview(self):
        for host in ("codex","hermes","antigravity"):
            args=["--host",host,"--session","thread","--context"]
            for message in ("Locate double MARK_PRIVATE","Explain the failing tests MARK_PRIVATE"):
                reply=self.cli("event","SessionStart",*args,payload={"prompt":message})
                self.assertNotIn("follow",reply)
                self.cli("event","Stop",*args,payload={})
        report=self.cli("predict","--stats")
        self.assertEqual(report["pending_intents"],3)
        for host in report["by_host"].values():
            self.assertEqual(host["next_intent"]["hits"],1)
        self.assertNotIn(b"MARK_PRIVATE",(self.home/"predict/state.sqlite").read_bytes())
        self.cli("predict","--why")
        self.assertEqual(self.cli("predict","--stats")["pending_intents"],2)
        self.cli("predict","--off")
        self.assertEqual(self.cli("predict","--stats")["pending_intents"],0)

    def test_research_cli_is_explicit_and_respects_isolation(self):
        self.event()
        data=self.cli("predict","--research","--json")
        self.assertEqual(data["status"],"insufficient")
        self.assertEqual(data["mode"],"shadow")
        self.assertEqual(self.cli("predict","--stats")["exposed"],0)
        self.cli("predict","--off")
        self.assertEqual(self.cli("predict","--research")["status"],"disabled")
        user,db=self.personal()
        self.env["UMBRA_LAB"]="test"
        self.assertEqual(self.cli("predict","--research")["mode"],"excluded")
        self.assertFalse(db.exists())

    def test_pause_forget_exposure(self):
        self.event()
        self.cli("predict","--why")
        self.cli("event","PostToolUse","--host","codex","--session","s","--context",
                 payload={"paths":["calc.py"]})
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["exposed"],1)
        self.assertEqual(stats["patterns"],0)
        self.assertEqual(stats["scores"],{})
        self.cli("predict","--off")
        self.event()
        self.assertEqual(self.cli("predict","--stats")["hosts"],stats["hosts"])
        self.cli("predict","--shadow")
        self.cli("predict","--forget")
        self.assertEqual(self.cli("predict","--stats")["hosts"],{})
        self.cli("mode","off")
        self.assertEqual(self.event()["guidance"],"")
        self.assertEqual(self.cli("predict","--stats")["hosts"],{})

    def test_real_executed_check_grades_only_once_on_clean_revision(self):
        (self.cwd/"test_calc.py").write_text(
            "import unittest\nfrom calc import double\nclass Example(unittest.TestCase):\n"
            "    def test_double(self): self.assertEqual(double(2),4)\n")
        self.git("-c","user.name=t","-c","user.email=t@example.invalid","commit","-qam","fixture")
        self.cli("mode","managed")
        self.cli("trust","python")
        for host in ("codex","antigravity","hermes"):
            self.cli("event","SessionStart","--host",host,"--session",host,
                     "--context",payload={"prompt":"Verify double"})
            receipt=self.cli("check","python","--fresh","--host",host)
            self.assertEqual((receipt["source"],receipt["state"]),("executed","passed"))
        report=self.cli("predict","--stats")
        for host in ("codex","antigravity","hermes"):
            value=report["by_host"][host]["shadow_value"]
            self.assertEqual((value["risk"]["issued"],value["risk"]["graded"]),(1,1))
            self.assertEqual(value["simulation"]["sent"],0)

    def test_real_hooks_and_shared_check_remain_silent(self):
        self.cli("mode","managed")
        self.cli("trust","python")
        root=str(self.cwd)
        for host,event,payload in [
            ("codex","UserPromptSubmit",dict(session_id="codex",cwd=root,prompt="verify double")),
            ("antigravity","SessionStart",dict(conversationId="ag",workspacePaths=[root],lastUserInput="review double")),
        ]:
            response=self.cli("hook",host,event,payload=payload)
            self.assertNotIn("forecast",json.dumps(response))
        self.event("hermes")
        stats=self.cli("predict","--stats")
        self.assertEqual(set(stats["hosts"]),{"codex","antigravity","hermes"})
        # This fixture contains no unittest methods. A forecast cannot turn it into a pass.
        r=subprocess.run([os.environ.get("UMBRA_TEST_CLI",str(Path.home()/".local/lib/umbra/umbra-native")),"check","python","--host","codex"],
                         cwd=self.cwd,env=self.env,capture_output=True,timeout=10)
        self.assertEqual(r.returncode,2)
        self.assertEqual(json.loads(r.stdout)["state"],"invalid")
        self.assertEqual(self.cli("predict","--why")["last_check"],"inconclusive")
        self.assertTrue(self.cli("status","--json")["profiles"]["python"]["current"])

    def test_locked_corrupt_and_symlink_store_cannot_block_coordination(self):
        self.event()
        path=self.home/"predict/state.sqlite"
        db=sqlite3.connect(path)
        try:
            db.execute("BEGIN EXCLUSIVE")
            self.assertEqual(self.event()["mode"],"advisory")
        finally:
            db.close()
        path.write_bytes(b"corrupt")
        self.assertEqual(self.event()["mode"],"advisory")
        path.unlink()
        path.symlink_to(self.cwd/"calc.py")
        self.assertEqual(self.event()["mode"],"advisory")
        self.assertEqual((self.cwd/"calc.py").read_text(),"def double(x): return x+x\n")


if __name__=="__main__":
    unittest.main()
