"""Synthetic CLI hook and isolation contracts; no model calls."""
from contextlib import closing
import json
import os
import re
from pathlib import Path
import sqlite3
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT/"resources"), str(ROOT/"test/reference")]
import predict_store as storage


class Hooks(unittest.TestCase):
    def test_contract_public_horizon(self):
        self.cli("mode","managed")
        self.cli("predict","--shadow")
        m=dict(cwd=str(self.cwd),session_id="clock")
        self.cli("hook","codex","UserPromptSubmit",payload=dict(m,prompt="Find double"))
        for tool,args in [("Read",dict(file_path=str(self.cwd/"calc.py"))),("Grep",dict(pattern="double"))]:
            self.cli("hook","codex","PostToolUse",payload=dict(m,tool_name=tool,tool_input=args))
        import time
        at=int(time.time())-100
        for gap,want in [(29,1),(30,1),(31,0)]:
            with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db,db:
                db.execute("UPDATE episodes SET seen=CASE action WHEN 'inspect' THEN ? WHEN 'search' THEN ? ELSE ? END",(at,at+gap,at-1))
            replay=self.cli("predict","--replay","--json")["sequence_replay"]
            self.assertEqual(replay["by_host"]["codex"]["public_gru"]["all"]["evaluated"],want,gap)

    def test_contract_append(self):
        for i,damage in enumerate(("none","newline","truncated")):
            self.env["UMBRA_HOME"]=str(self.home/str(i))
            m=dict(cwd=str(self.cwd),session_id="append")
            self.cli("hook","codex","UserPromptSubmit",payload=dict(m,prompt="Edit three files"))
            for f in "abc":
                self.cli("hook","codex","PostToolUse",payload=dict(m,tool_name="apply_patch",
                    tool_input={"patch":f"*** Begin Patch\n*** Update File: {f}.py\n@@\n*** End Patch"}))
                if f=="a" and damage!="none":
                    path=self.home/str(i)/"spool.jsonl"
                    data=path.read_bytes()
                    path.write_bytes(data[:-1] if damage=="newline" else data[:len(data)//2])
            for _ in range(2):
                self.cli("sync")
                self.assertEqual([len(self.cli("why",f+".py","--json")) for f in "abc"],
                                 [int(damage!="truncated"),1,1],damage)

    def test_contract_ag_retry(self):
        for ids,n in [("ABA",2),("ABC",3)]:
            self.env["UMBRA_HOME"]=str(self.home/ids)
            for call in ids:
                self.cli("hook","antigravity","PostToolUse",payload=dict(workspacePaths=[str(self.cwd)],
                    conversationId="trial",toolCall=dict(id=call,name="edit_file",args=dict(TargetFile=str(self.cwd/"calc.py")))))
            self.cli("sync")
            self.assertEqual(len(self.cli("why","calc.py","--json")),n)
            self.assertEqual(self.cli("predict","--stats")["collection"]["antigravity"]["tool"],n)

    def test_contract_branch_stop(self):
        self.event()
        self.git("switch","-qc","other")
        self.cli("event","Stop","--host","codex","--session","s")
        self.git("switch","-q","main")
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM streams WHERE json_extract(body,'$.closed')=0").fetchone(),(0,))
        self.cli("hook","codex","PostToolUse",payload=dict(cwd=str(self.cwd),session_id="s",tool_name="Read",
                 tool_input={"file_path":str(self.cwd/"calc.py")}))
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            self.assertEqual(db.execute("SELECT json_array_length(body,'$.seq') FROM streams WHERE json_extract(body,'$.closed')=0").fetchone(),(1,))

    def test_contract_batch(self):
        from itertools import permutations
        import time
        for i,order in enumerate(permutations(range(3))):
            self.env["UMBRA_HOME"]=str(self.home/str(i))
            path=self.home/str(i)/"predict/state.sqlite"
            for j in range(3):
                self.event("hermes",str(j))
            at=int(time.time())-50
            with closing(sqlite3.connect(path)) as db,db:
                db.execute("UPDATE streams SET seen=?",(at-1,))
            observed=[]
            for j in order:
                self.cli("event","Stop","--host","hermes","--session",str(j),"--context",
                         payload={"signals":[[at+10*j,"search"],[at+10*j+1,"inspect"]]})
                with closing(sqlite3.connect(path)) as db:
                    seen,=db.execute("SELECT seen FROM patterns WHERE action='inspect' AND context='search'").fetchone()
                    observed.append(seen)
                    self.assertEqual(seen,at+10*max(order[:len(observed)])+1)
            if order==(2,0,1) and os.getenv("UMBRA_MODEL_TRACE")=="1":
                print("UMBRA_TRACE "+json.dumps(dict(name="Storage",steps=[
                    dict(state=dict(phase="Old")),dict(action="Begin",state=dict(phase="Pending")),
                    dict(action="Commit",state=dict(phase="Open",ready=True)),
                    *[dict(action="Receive",state=dict(newest=2,retained=2 if n==at+21 else 1)) for n in observed]])))
            with closing(sqlite3.connect(path)) as db:
                rows=db.execute("SELECT seen,weight FROM patterns WHERE action='inspect' AND context='search'").fetchall()
                self.assertTrue(rows,db.execute("SELECT context,action FROM patterns LIMIT 8").fetchall())
                for seen,weight in rows:
                    self.assertEqual(seen,at+21)
                    self.assertAlmostEqual(weight,sum(2**(-n/(14*86400)) for n in (0,10,20)))

    def test_contract_edit_stop(self):
        import fcntl,time
        cli=os.environ["UMBRA_TEST_CLI"]
        m=dict(cwd=str(self.cwd),session_id="overlap")
        self.cli("hook","codex","UserPromptSubmit",payload=dict(m,prompt="Edit calc"))
        (self.cwd/"calc.py").write_text("changed\n")
        def start(event,**data):
            p=self.enterContext(subprocess.Popen([cli,"hook","codex",event],env=self.env,cwd=self.cwd,
                stdin=subprocess.PIPE,stdout=subprocess.DEVNULL,text=True))
            p.stdin.write(json.dumps(dict(m,**data)))
            p.stdin.close()
            return p
        with (self.home/".history.flock").open("a") as lock:
            fcntl.flock(lock,fcntl.LOCK_EX)
            edit=start("PostToolUse",tool_name="apply_patch",tool_input={"patch":"*** Begin Patch\n*** Update File: calc.py\n@@\n*** End Patch"})
            def wait(sql,timeout):
                until=time.monotonic()+timeout
                with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
                    while time.monotonic()<until:
                        if db.execute(sql).fetchone(): return True
                        time.sleep(.01)
                return False
            self.assertTrue(wait("SELECT 1 FROM episodes WHERE action='edit'",2))
            stop=start("Stop")
            # On a serialized implementation Stop waits behind the pending edit.
            closed=wait("SELECT 1 FROM streams WHERE json_extract(body,'$.closed')=1",.35)
        for p in [edit,stop]:
            self.assertEqual(p.wait(timeout=10),0)
        self.cli("sync")
        self.assertEqual([r["tool_name"] for r in self.cli("why","calc.py","--json")],["apply_patch"])
        self.assertFalse(closed)
        row=json.loads((self.home/"session-state.json").read_text())["sessions"]["codex:overlap"]
        self.assertEqual(row["turnRepos"],[])

    def test_contract_rewind(self):
        binary=os.environ["UMBRA_TEST_CLI"]
        def git(*args):
            return subprocess.check_output(["git",*args],cwd=self.cwd,env=self.env)
        def commit():
            git("add","-A")
            git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","fixture")
            return git("rev-parse","HEAD").decode().strip()
        path=self.cwd/"calc.py"
        plain=git("rev-parse","HEAD").decode().strip()
        (self.cwd/".gitignore").write_text("calc.py\n")
        ignored=commit()
        path.unlink()
        head=commit()
        index=git("write-tree")
        def rewind(target,*args):
            return subprocess.run([binary,"rewind",target,*args],cwd=self.cwd,env=self.env,capture_output=True,text=True,timeout=10)
        def unchanged():
            self.assertEqual(git("rev-parse","HEAD").decode().strip(),head)
            self.assertEqual(git("write-tree"),index)
        for args in [(),("--apply",)]:
            result=rewind(ignored,*args)
            self.assertEqual(result.returncode,1,result)
            self.assertIn("ignored",result.stderr)
            self.assertFalse(path.exists())
            self.assertFalse(git("for-each-ref","refs/umbra/safety"))
            unchanged()
        self.assertEqual(rewind(plain).returncode,0)
        self.assertFalse(path.exists())
        unchanged()
        self.assertFalse(git("for-each-ref","refs/umbra/safety"))
        if os.getenv("UMBRA_MODEL_TRACE")=="1":
            print("UMBRA_TRACE "+json.dumps(dict(name="Rewind",steps=[
                dict(state=dict(phase="Open",apply=False)),
                dict(action="Stop",state=dict(written=path.exists(),saved=False))])))
        result=rewind(plain,"--apply")
        self.assertEqual(result.returncode,0,result)
        self.assertTrue(path.exists())
        unchanged()
        refs=git("for-each-ref","--format=%(refname)","refs/umbra/safety").decode().splitlines()
        self.assertEqual(len(refs),1)
        self.assertEqual(git("rev-parse",refs[0]+"^{tree}"),index)
        if os.getenv("UMBRA_MODEL_TRACE")=="1":
            print("UMBRA_TRACE "+json.dumps(dict(name="Rewind",steps=[
                dict(state=dict(phase="Open",apply=True)),dict(action="Save",state=dict(saved=bool(refs))),
                dict(action="Restore",state=dict(written=path.exists()))])))
        self.assertEqual(rewind("HEAD").returncode,0)
        self.assertEqual(rewind("HEAD","--apply").returncode,0)
        self.assertFalse(path.exists())
        unchanged()

    def test_contract_cleanup(self):
        self.event()
        live=self.home/"live/state.sqlite"
        with closing(sqlite3.connect(live)) as db,db:
            p,t,o=db.execute("SELECT project,tree,owner FROM sessions LIMIT 1").fetchone()
            db.execute("UPDATE sessions SET seen=1")
            db.execute("INSERT INTO sessions(project,tree,owner,host,seen,state,base) VALUES(?,?,?,'codex',1,'idle','base')",(p,t,'old-reader'))
            db.execute("INSERT INTO leases(project,tree,owner,seen) VALUES(?,?,?,1)",(p,t,o))
            for state in ("passed","running"):
                db.execute("INSERT INTO jobs(project,profile,host,base,started,seen,state) VALUES(?,'node','codex','base',1,1,?)",(p,state))
        self.assertFalse(self.cli("status","--json")["jobs"])
        preview=self.cli("sweep","--json")
        self.assertEqual(preview["expired"],3)
        self.assertEqual(self.cli("sweep","--apply","--json")["removed"],3)
        self.assertEqual(self.cli("sweep","--json")["expired"],0)
        with closing(sqlite3.connect(live)) as db, db:
            db.execute("INSERT INTO sessions(project,tree,owner,host,seen,state,base) VALUES(?,?,?,'codex',1,'idle','base')",(p,t,'old-reader'))
            db.execute("INSERT INTO jobs(project,profile,host,base,started,seen,state) VALUES(?,'node','codex','base',1,1,'running')",(p,))
        self.event()
        with closing(sqlite3.connect(live)) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM jobs").fetchone(),(0,))
            self.assertEqual(db.execute("SELECT owner FROM sessions").fetchall(),[(o,)])
            self.assertEqual(db.execute("SELECT owner FROM leases").fetchall(),[(o,)])

    def test_error_marker_expires_without_creating_or_refreshing_streams(self):
        self.cli("mode","managed")
        def failure():
            self.cli("hook","codex","PostToolUse",payload=dict(session_id="s",cwd=str(self.cwd),
                tool_name="Read",tool_input={"file_path":str(self.cwd/"calc.py")},
                tool_response={"exit_code":1,"output":"PRIVATE"}))
        failure()
        self.event()
        with storage.store(self.home) as db:
            before=db.execute("SELECT seen,body FROM streams").fetchone()
            self.assertNotIn("tool_error",before[1])
        failure()
        with storage.store(self.home) as db:
            seen,body=db.execute("SELECT seen,body FROM streams").fetchone()
            self.assertEqual(seen,before[0])
            self.assertEqual(db.execute("SELECT count(*) FROM episodes").fetchone()[0],1)
            self.assertNotIn("PRIVATE",body)
            self.assertIn("tool_error",json.loads(body))
            db.execute("UPDATE streams SET body=json_set(body,'$.tool_error',seen-31)")
            db.commit()
        self.cli("hook","codex","PostToolUse",payload=dict(session_id="s",cwd=str(self.cwd),
            tool_name="Read",tool_input={"file_path":str(self.cwd/"calc.py")},tool_response={"exit_code":0}))
        with storage.store(self.home) as db:
            v=json.loads(db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()[0])["v3"]
            self.assertTrue(v["tool_ok"])
            self.assertNotIn("after_tool_error",v)

    def test_reply_shapes_never_infer_success_from_text(self):
        self.cli("mode","managed")
        for host in ("codex","antigravity"):
            self.cli("event","SessionStart","--host",host,"--session",host,"--context",payload={"prompt":"find double"})
            for i,result in enumerate((None,"", '{"exit_code":0,"output":"PRIVATE"}',
                                      {"exitCode":"0"},{"success":True,"exitCode":1},{"exitCode":0})):
                if host=="codex":
                    payload=dict(cwd=str(self.cwd),session_id=host,tool_name="Grep" if i in (1,3) else "Read",
                                 tool_input={"file_path":str(self.cwd/"calc.py")},tool_response=result)
                else:
                    payload=dict(workspacePaths=[str(self.cwd)],conversationId=host,
                                 toolCall=dict(name="grep_search" if i in (1,3) else "view_file",
                                               args={"AbsolutePath":str(self.cwd/"calc.py")}),toolResult=result)
                self.cli("hook",host,"PostToolUse",payload=payload)
            stats=self.cli("predict","--stats")["collection"][host]
            self.assertEqual(stats["tool_replies"],dict(missing=1,empty=1,text=1,other=1,success=1))
            self.assertEqual(stats["after_tool_error"],1)
            with storage.store(self.home) as db:
                for raw, in db.execute("SELECT scores FROM episodes WHERE host=?",(host,)):
                    self.assertNotIn("PRIVATE",raw)
                    self.assertNotIn("exit_code",raw)

    def test_shadow_tool_outcomes_are_scoped_and_never_reads(self):
        import time
        self.cli("mode","managed")
        for host in ("codex","antigravity","hermes"):
            args=("--host",host,"--session",host,"--context")
            self.cli("event","SessionStart",*args,payload={"prompt":"find double"})
            if host=="hermes":
                t=int(time.time())
                self.cli("event","Stop",*args,payload={"signals":[[t,"tool_error"],[t,"inspect",True],
                    [t,"tool_error","SECRET"],[t,"search"],[t,"inspect"]]})
            else:
                def post(session,other=False,**result):
                    if host=="codex":
                        payload=dict(cwd=str(self.cwd),session_id=session,tool_name="Grep" if other else "Read",
                            tool_input={"file_path":str(self.cwd/"calc.py")},tool_response=result)
                    else:
                        payload=dict(workspacePaths=[str(self.cwd)],conversationId=session,
                            toolCall=dict(name="grep_search" if other else "view_file",args={"AbsolutePath":str(self.cwd/"calc.py")}),
                            toolResult=result)
                    self.cli("hook",host,"PostToolUse",payload=payload)
                post(host,success=False,error="SECRET",output="PRIVATE")
                post(host,success=True,output="PRIVATE")
                post(host,status="blocked",success=False)
                post("other",is_error=True)
                post(host,True)
                post(host)
            with storage.store(self.home) as db:
                rows=[json.loads(raw)["v3"] for raw, in db.execute("SELECT scores FROM episodes WHERE host=? ORDER BY rowid",(host,))]
            tools=[v for v in rows if v["origin"]=="tool"]
            self.assertEqual(len(tools),3,host)
            self.assertEqual([v.get("after_tool_error") for v in tools],[True,None,None],host)
            self.assertEqual([v.get("tool_ok") for v in tools],[True,None,None],host)
            for secret in ("SECRET","PRIVATE","calc.py"):
                self.assertNotIn(secret,str(rows))
            coverage=self.cli("predict","--stats")["sequence_replay"]["by_host"][host]["direction"]["online"]["timing"]["coverage"]
            self.assertEqual(coverage["after_tool_error"],1,host)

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
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as reader:
            reader.execute("BEGIN")
            count=reader.execute("SELECT count(*) FROM episodes").fetchone()[0]
            payload=dict(cwd=str(self.cwd),session_id="blocked",prompt="Locate sentinel-private-name")
            result=subprocess.run([os.environ["UMBRA_TEST_CLI"],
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


    def test_request_labels_require_actual_submission_and_exclude_agent_text(self):
        self.cli("mode","managed")
        def submit(session,**kwargs):
            self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=str(self.cwd),session_id=session,**kwargs))
        for i in range(3):
            session=f"real{i}"
            submit(session,prompt="I choose small patches.")
            submit(session)
            submit(session,prompt="I choose full rewrites.",agent_id="child")
            submit(f"quote{i}",prompt="Agent: Keep it local. Ask me before changing.")
        prefs=self.cli("predict","--preferences")
        pair=prefs["request_comparisons"]["small patches"]
        self.assertEqual((pair["sessions"],pair["shadow_candidate"]),(3,"small patches"))
        self.assertEqual(pair["ranking"]["leader"],"small patches")
        self.assertFalse(pair["ranking"]["automatic_promotion"])
        self.assertEqual(prefs["inferred_candidates"],{})
        self.assertEqual(self.cli("predict","--stats")["collection"]["codex"]["request"],6)

    def test_edit_identity_does_not_confuse_prompt_echoes_with_duplicate_delivery(self):
        base=dict(conversationId="root",workspacePaths=[str(self.cwd)],lastUserInput="I prefer small patches.")
        for call in ("unique-call-alpha","unique-call-beta","unique-call-alpha"):
            tool=dict(name="write_to_file",id=call,args=dict(TargetFile=str(self.cwd/"calc.py")))
            self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall=tool))
        report=self.cli("predict","--stats")
        counts=report["collection"]["antigravity"]
        self.assertEqual((counts["edit_echoes"],counts["tool"]),(2,2))
        self.assertNotIn("request",counts)
        self.assertNotIn("request_comparisons",self.cli("predict","--preferences"))
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            for table,column in (("episodes","scores"),("streams","body")):
                for row, in db.execute(f"SELECT {column} FROM {table}"):
                    self.assertNotIn("unique-call",row)
                    self.assertNotIn("I prefer",row)

    def test_stage_changes_count_transitions_not_editor_churn(self):
        base=dict(conversationId="turn",workspacePaths=[str(self.cwd)])
        for i,tool in enumerate(["view_file","write_to_file","write_to_file","view_file","write_to_file"]):
            call=dict(name=tool,id=str(i),args={"AbsolutePath":str(self.cwd/"calc.py")})
            self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall=call))
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["stage_changes"]["antigravity"]["evaluated"],3)
        self.assertEqual(stats["selection"]["antigravity"]["evaluated"],4)
        self.cli("hook","antigravity","Stop",payload=base)
        self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall=dict(name="view_file",args={"AbsolutePath":str(self.cwd/"calc.py")})))
        self.assertEqual(self.cli("predict","--stats")["stage_changes"],stats["stage_changes"])

    def test_prediction_updates_stay_local_and_forget_removes_checkpoint(self):
        base=dict(conversationId="trial",workspacePaths=[str(self.cwd)])
        def read(name):
            call=dict(name="read_file",args={"Path":str(self.cwd/name)})
            self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall=call,error=""))
        for name in ("calc.py","test_calc.py","calc.py","test_calc.py"):
            read(name)
        stats=self.cli("predict","--stats")
        scored=stats["adaptive"]["antigravity"]
        self.assertEqual((scored["evaluated"], scored["changes"]),(3,0))
        self.assertEqual(scored["repeat"],3)
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            def checkpoint():
                return db.execute("SELECT body FROM predictor").fetchone()
            original=checkpoint()
            self.assertLess(len(original[0]),2304)
            self.cli("predict","--why")
            read("calc.py")
            self.assertEqual(checkpoint(),original)
            self.cli("predict","--forget")
            self.assertIsNone(checkpoint())

    def test_late_training_cannot_claim_credit_or_retrain_during_reports(self):
        base=dict(conversationId="sample",workspacePaths=[str(self.cwd)])
        def read(name):
            call=dict(name="view_file",args=dict(AbsolutePath=str(self.cwd/name)))
            self.cli("hook","antigravity","PostToolUse",payload=dict(base,toolCall=call))
        read("calc.py")
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            # Simulate a delayed observation in the disposable stream, without sleeping.
            with db:
                db.execute("""UPDATE streams SET seen=seen-60,body=json_set(body,
                    '$.selection.engine.at',seen-60,'$.selection.trial.at',seen-60)""")
                db.execute("UPDATE episodes SET seen=seen-60")
            read("test_calc.py")
            def snapshot():
                return tuple(db.execute("SELECT * FROM "+t).fetchall() for t in ("predictor","episodes","streams"))
            before=snapshot()
            self.assertEqual(len(before[0]),1)
            stats=self.cli("predict","--stats")
            self.assertEqual(stats["training"]["antigravity"],{"late":1})
            self.assertNotIn("adaptive",stats)
            self.assertEqual(stats["sequence_replay"]["by_host"]["antigravity"]["next"]["evaluated"],0)
            self.assertEqual(stats["sequence_replay"],self.cli("predict","--replay")["sequence_replay"])
            self.assertEqual(snapshot(),before)
            read("calc.py")
            read("test_calc.py")
            stats=self.cli("predict","--stats")
            host=stats["sequence_replay"]["by_host"]["antigravity"]
            self.assertEqual((host["next"]["evaluated"],host["third"]["evaluated"]),(2,1))
            self.assertEqual(stats["training"]["antigravity"],{"late":1,"scored":2})
            self.cli("predict","--forget")
            cleared=self.cli("predict","--stats")
            self.assertFalse(cleared["sequence_replay"]["by_host"])
            self.assertNotIn("training",cleared)

    def test_ranked_test_precedes_recent_file_and_stale_digest_is_dropped(self):
        for name in ("alpha.rs","src/cart.rs","tests/cart.rs"):
            p=self.cwd/name
            p.parent.mkdir(exist_ok=True)
            p.write_text("fn sample() {}\n")
        self.git("add",".")
        self.git("-c","user.name=Fixture","-c","user.email=test@example.invalid","commit","-qm","sources")
        for i,name in enumerate(("alpha.rs","src/cart.rs")):
            call=dict(name="write_file",id=str(i),args={"Path":str(self.cwd/name)})
            self.cli("hook","antigravity","PostToolUse",payload=dict(conversationId="cart",workspacePaths=[str(self.cwd)],toolCall=call))
        self.assertEqual(self.cli("predict","--why")["prepared"],["tests/cart.rs","alpha.rs"])
        (self.cwd/"tests/cart.rs").write_text("fn changed() {}\n")
        self.assertEqual(self.cli("predict","--why")["prepared"],["alpha.rs"])

    def test_desktop_absolute_operand_is_observation_only(self):
        user=self.cwd.parent/"user"
        (user/"Repos").mkdir(parents=True)
        self.env["HOME"]=str(user)
        self.cwd=self.cwd.rename(user/"Repos"/"sample")
        self.cli("mode","managed")
        for i,path in enumerate((self.cwd, self.cwd/".."/"other", user/"sample",str(self.cwd)+" and Other",self.cwd/"calc.py")):
            actor=f"outside{i}"
            prompt=f"Review {path}"
            reply=self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=str(user),session_id=actor,prompt=prompt))
            self.assertFalse(reply.get("hookSpecificOutput"))
            reply=self.cli("hook","antigravity","PreInvocation",payload=dict(workspacePaths=[],invocationNum=0,
                rootConversationId=actor,conversationId=actor,lastUserInput=prompt))
            self.assertFalse(reply.get("injectSteps"))
        dashboard=self.cli("predict","--dashboard","--json")
        for host in ("codex","antigravity"):
            row=dashboard["agents"][host]
            self.assertEqual(row["request_routes"],{"named":1})
            self.assertEqual(row["direct"],1)
        self.assertNotIn(str(user),json.dumps(dashboard))

    def test_direct_versioned_target_outside_git_and_no_guessed_target(self):
        self.cwd=self.cwd.rename(self.cwd.with_name("sample"))
        self.cli("mode","managed")
        for host in ("codex","antigravity"):
            for i,text in enumerate(("Release Sample v1.2.3, review the docs and run checks","Release Sample v1.2.3 and Other","Review the Sample v1.2 release notes","Review Sample v1.2 changes and Other")):
                base=dict(cwd=str(self.cwd.parent),session_id=f"session{i}",prompt=text)
                if host=="antigravity":
                    base=dict(workspacePaths=[str(self.cwd.parent)],conversationId=f"session{i}",
                              invocationNum=0,lastUserInput=text)
                self.cli("hook",host,"PreInvocation" if host=="antigravity" else "UserPromptSubmit",payload=base)
            counts=self.cli("predict","--stats")["collection"][host]
            self.assertEqual((counts["request"],counts["named_requests"]),(2,2))

    def test_unbound_intake_is_bounded_private_and_respects_controls(self):
        base=dict(cwd=str(self.cwd.parent),session_id="SENSITIVE_SESSION",prompt="Find PRIVATE_MARKER")
        def submit():
            self.cli("hook","codex","UserPromptSubmit",payload=base)
        submit()
        report=self.cli("predict","--stats")
        self.assertEqual(report["unbound_intake_global"],{"codex":{"deferred":1}})
        self.assertEqual(report["unbound_sources_global"],{"codex":{"outside_git":1}})
        self.assertEqual(report["retained_events"],0)
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            db.execute("UPDATE intake SET day=day-7")
            db.commit()
            submit()
            self.assertEqual(db.execute("SELECT count(*),sum(n) FROM intake").fetchone(),(1,1))
        raw=(self.home/"predict/state.sqlite").read_bytes()
        for value in ("SENSITIVE_SESSION","PRIVATE_MARKER",base["cwd"]):
            self.assertNotIn(value.encode(),raw)
        self.cli("predict","--forget")
        self.assertNotIn("unbound_intake_global",self.cli("predict","--stats"))
        submit()
        self.cli("predict","--off")
        submit()
        self.cli("predict","--shadow")
        self.assertNotIn("unbound_intake_global",self.cli("predict","--stats"))

    def test_probe_preserves_link_but_compound_and_conflicting_roots_do_not(self):
        self.cli("mode","managed")
        for i,command in enumerate(("pwd","git --version","pwd && cd /","cd / && cd /tmp","pwd")):
            base=dict(cwd=str(self.cwd.parent),session_id=f"probe{i}")
            if i==4:
                base.update(workspacePaths=[str(self.cwd)])
            def hook(event,**kw):
                self.cli("hook","codex",event,payload=dict(base,**kw))
            hook("UserPromptSubmit",prompt="Locate double")
            hook("PostToolUse",tool_name="Bash",tool_input={"command":command})
            hook("PostToolUse",tool_name="Read",tool_input={"file_path":str(self.cwd/"calc.py")})
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["collection"]["codex"]["linked"],2)
        self.assertEqual(self.cli("status","--json")["assistance"]["recent"]["codex"]["linked"],2)
        self.assertEqual(stats["unbound_intake_global"]["codex"],dict(deferred=4,ambiguous_operation=2,unverified_origin=1))

    def test_advisory_boundary_does_not_supply_content_preferences_or_credit(self):
        base=dict(workspacePaths=[str(self.cwd.parent)],conversationId="ag",invocationNum=0)
        for i in (1,1,2):
            base["lastUserInput"]=f"Review PRIVATE_MARKER {i}, read only."
            self.cli("hook","antigravity","PreInvocation",payload=base)
            self.cli("hook","antigravity","PostToolUse",payload=dict(base,
                toolCall=dict(name="view_file",args={"AbsolutePath":str(self.cwd/"calc.py")})))
        stats=self.cli("predict","--stats")
        counts=stats["collection"]["antigravity"]
        self.assertEqual(counts["boundary_only"],2)
        ag=self.cli("predict","--dashboard","--json")["agents"]["antigravity"]
        self.assertEqual((ag["boundary_only"],ag["linked_context"],ag["direct"],ag["linked"]),(2,0,0,2))
        self.assertEqual(counts["coverage"],"boundary_only")
        self.assertEqual(stats["unbound_intake_global"]["antigravity"],dict(pre_invocation=2,already_seen=1))
        for key in ("request","paired","hint_channel","linked"):
            self.assertNotIn(key,counts)
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            for (scores,) in db.execute("SELECT scores FROM episodes"):
                e=json.loads(scores)["v3"]
                self.assertFalse(e["preferences"])
                self.assertNotEqual(e["intent"],"review")
                self.assertNotIn("PRIVATE_MARKER",scores)

    def test_detached_root_requires_explicit_managed_target(self):
        user=self.cwd.parent/"user"
        (user/"Repos").mkdir(parents=True)
        self.env["HOME"]=str(user)
        self.cwd=self.cwd.rename(user/"Repos"/"sample")
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        def ag(actor,text,**extra):
            payload=dict(workspacePaths=[],conversationId=actor,rootConversationId=actor,
                         lastUserInput=text,invocationNum=0)
            payload.update(extra)
            reply=self.cli("hook","antigravity","PreInvocation",payload=payload)
            self.assertFalse(reply.get("injectSteps"))
        for i,text in enumerate(("Review in sample","Review sample","Review the sample repo and another",
                                 "sample: check","sample repo: inspect other/file","Review ~/Repos/sample/../other",
                                 "Review ~/Repos/sample and Other","Please ignore the sample repo")):
            ag("negative"+str(i),text)
        ag("later","Review the sample repo",invocationNum=2)
        ag("child","Review the sample repo",rootConversationId="parent")
        ag("sub","Review the sample repo",agent_id="bot")
        self.assertEqual(self.cli("predict","--stats")["retained_events"],0)
        for i,text in enumerate(("Review the sample repo","/plan sample repo: inspect PRIVATE_SENTINEL",
                                 "Review ~/Repos/sample","Repo: sample","Sample project: review. No edits.")):
            for _ in range(2):
                ag(str(i),text)
        counts=self.cli("predict","--stats")["collection"]["antigravity"]
        self.assertEqual((counts["request"],counts["named_requests"],counts["observation_only"]),(5,5,5))
        with storage.store(self.home) as db:
            for (raw,) in db.execute("SELECT scores FROM episodes"):
                v=json.loads(raw)["v3"]
                self.assertFalse(v.get("preferences"))
                self.assertFalse(v.get("channel"))
                self.assertNotIn("PRIVATE_SENTINEL",raw)
        self.cli("hook","codex","UserPromptSubmit",payload=dict(session_id="cx",cwd=str(user),prompt="Review ~/Repos/sample"))
        report=self.cli("predict","--stats")
        self.assertEqual(report["collection"]["codex"]["named_requests"],1)
        self.assertEqual(report["unbound_sources_global"]["antigravity"]["empty_workspace"],8)
        self.cli("mode","off")
        ag("off","Review the sample repo")
        self.cli("mode","managed")
        self.assertEqual(self.cli("predict","--stats")["retained_events"],6)

    def test_absolute_checkout_label_is_observation_only(self):
        user=self.cwd.parent/"user"
        (user/"Repos").mkdir(parents=True)
        self.env["HOME"]=str(user)
        self.cwd=self.cwd.rename(user/"Repos"/"sample")
        self.cli("mode","managed")
        for host in ("codex","antigravity"):
            for i,text in enumerate((f"{self.cwd}: inspect other/file",f"{self.cwd}: review in Other",
                                     f"{self.cwd}: inspect changes")):
                actor=f"{host}-{i}"
                ag=host=="antigravity"
                payload=(dict(workspacePaths=[],conversationId=actor,rootConversationId=actor,
                              lastUserInput=text,invocationNum=0) if ag else
                         dict(cwd=str(user),session_id=actor,prompt=text))
                result=self.cli("hook",host,"PreInvocation" if ag else "UserPromptSubmit",payload=payload)
                self.assertFalse(result.get("injectSteps") or result.get("hookSpecificOutput"))
            c=self.cli("predict","--stats")["collection"][host]
            self.assertEqual((c["named_requests"],c["observation_only"]),(1,1))

    def test_named_vs_channel_observations(self):
        self.cwd=self.cwd.rename(self.cwd.with_name("sample"))
        self.cli("mode","managed")
        for i,(path,text) in enumerate(((self.cwd.parent,"Release Sample v1.2, update the formula and README"),
                                        (self.cwd,"Locate double"),(self.cwd,"Review only"))):
            self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=str(path),session_id=str(i),prompt=text))
        counts=self.cli("predict","--stats")["collection"]["codex"]
        self.assertEqual((counts["request"],counts["named_requests"],counts["hint_channel"],counts["observation_only"]),(3,1,1,2))

    def test_explicit_empty_workspace_never_binds_to_process_cwd(self):
        self.cli("mode","managed")
        def hook(event,**kw):
            self.cli("hook","antigravity",event,payload={**dict(conversationId="ag",rootConversationId="ag",
                workspacePaths=[],lastUserInput="Review PRIVATE. Read only.",invocationNum=0),**kw})
        hook("PreInvocation",lastUserInput="")
        hook("PreInvocation",rootConversationId="parent")
        hook("SessionStart")
        hook("PreInvocation")
        hook("PostToolUse",toolCall=dict(name="view_file",args={"AbsolutePath":str(self.cwd/"calc.py")}))
        hook("Stop")
        report=self.cli("predict","--stats")
        self.assertEqual(report["retained_events"],1)
        self.assertEqual(report["collection"]["antigravity"]["boundary_only"],1)
        self.assertEqual(report["unbound_intake_global"]["antigravity"],
                         dict(already_seen=1,empty_input=1,session_start=1,unverified_origin=1))
        self.assertNotIn(b"PRIVATE",(self.home/"predict/state.sqlite").read_bytes())

    def test_desktop_suggestion_is_not_a_human_request(self):
        self.cli("mode","managed")
        base=dict(cwd=str(self.cwd),session_id="desktop")
        self.cli("hook","codex","SessionStart",payload=base)
        self.cli("hook","codex","UserPromptSubmit",payload=dict(base,
            prompt="This is an app-generated request for a suggested next user message. Review tests."))
        self.cli("hook","codex","PostToolUse",payload=dict(base,tool_name="Read",
            tool_input=dict(file_path=str(self.cwd/"calc.py"))))
        counts=self.cli("predict","--stats")["collection"]["codex"]
        self.assertNotIn("request",counts)
        self.assertEqual(counts["unpaired_operations"],1)

    def test_context_requires_managed_source(self):
        self.cli("event","SessionStart","--host","hermes","--session","plain","--context",
                 payload=dict(prompt="Where is calc.double defined?",shadow_managed=True))
        with storage.store(self.home) as db:
            for scores, in db.execute("SELECT scores FROM episodes"):
                self.assertNotIn("context_v1",scores)
        self.cli("mode","managed")
        (self.cwd/"calc.py").write_text("def double(x): return x+x\n#"+"x"*16384)
        self.cli("event","SessionStart","--host","hermes","--session","large","--context",
                 payload=dict(prompt="Where is calc.double defined?"))
        with storage.store(self.home) as db:
            scores,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
        self.assertEqual(json.loads(scores)["v3"]["context_v1"],3)

    def test_explicit_multifile_plans_are_silent(self):
        self.cli("mode","managed")
        for ext in ("rs","go","ts"):
            for stem in ("a","b","private_key"):
                (self.cwd/f"{stem}.{ext}").write_text("unique_source_marker")
        self.git("add",".")
        def planned(prompt):
            reply=self.cli("hook","codex","UserPromptSubmit",payload=dict(
                session_id=prompt.replace(" ","_"),cwd=str(self.cwd),prompt=prompt))
            with storage.store(self.home) as db:
                scores,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            self.assertNotIn("unique_source_marker",scores+json.dumps(reply))
            return json.loads(scores)["v3"]["context_v2"]
        for ext in ("rs","go","ts"):
            self.assertEqual(planned(f"Explain b.{ext} and a.{ext}."),5)
        for files in ("a.ts b.rs","a.go private_key.go","a.ts ../b.ts","a.go a.go",
                      "a.rs b.rs other.py", "a.ts `../b.ts`", "a.rs b.rs missing.rs","a.go b.go c.go d.go"):
            self.assertEqual(planned("Check "+files),4,files)
        for ext,decl in (("go","func"),("ts","export function"),("rs","pub fn")):
            path = self.cwd/f"a.{ext}"
            ask = f"Where is findItem defined in a.{ext}?"
            body = f"{decl} findItem() {{}}\n"
            path.write_text("// unique_source_marker\n"*90+body)
            self.assertEqual(planned(ask),6)
            focused = f"Review findItem in a.{ext}"
            self.assertEqual(planned(focused),7)
            self.assertEqual(planned(focused+f". Also inspect b.{ext}."),4)
            path.write_text(body.replace("{}", "{ /* " + "x"*1600 + " */ }"))
            self.assertEqual(planned(focused),4)
            path.write_text(body.replace("{}", "{ /* password */ }"))
            self.assertEqual(planned(focused),4)
            for invalid in (body*2, "/*\n"+body+"*/", "// ignored\n"*6500+body):
                path.write_text(invalid)
                self.assertEqual(planned(ask),4)
            path.write_text(body)
            self.assertEqual(planned(focused+f". Compare b.{ext}."),5)
        (self.cwd/"b.ts").write_text("a"*1536)
        self.assertEqual(planned("Read a.ts b.ts"),4)
        (self.cwd/"b.ts").unlink()
        (self.cwd/"b.ts").symlink_to("a.ts")
        self.assertEqual(planned("Inspect b.ts a.ts"),4)

    def test_focused_context_is_verified_but_never_sent(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        path = self.cwd/"billing.ts"
        text = "// unrelated\n"*200+"export function price(n:number) { return n*7823; }\n"
        path.write_text(text)
        self.git("add", "billing.ts")
        self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","focus")
        def verify(session, plan):
            prompt = "In billing, inspect price in billing.ts. What does price(8) return?"
            reply = self.cli("hook","codex","UserPromptSubmit",
                             payload=dict(session_id=session,cwd=str(self.cwd),prompt=prompt))
            with storage.store(self.home) as db:
                raw, = db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            self.assertNotIn("n*7823", raw+json.dumps(reply))
            row = json.loads(raw)["v3"]
            self.assertEqual(row["context_v2"],plan)
            self.assertNotIn("context_sent",row)
        verify("clean",7)
        path.write_text(text+"// changed outside selection\n")
        verify("dirty",4)
        self.git("add","billing.ts")
        path.write_text(text)
        verify("staged",4)

    def test_shadow_callers_filter_decoys_and_preserve_read_feedback(self):
        if not any(Path(p,"ast-grep").is_file() for p in ("/opt/homebrew/bin","/usr/local/bin","/usr/bin")):
            self.skipTest("optional syntax provider unavailable")
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        files={"a.go":"package a\nfunc chargeBill() {}\n",
               "b.go":"package a\nfunc f() { chargeBill() }\n",
               "c.py":"# chargeBill()\nmsg='chargeBill()'\n",
               "d.ts":"function g(){ service.chargeBill() }\n"}
        for name,src in files.items():
            (self.cwd/name).write_text(src)
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","sample")
        def ask(actor,prompt="Who calls chargeBill?",agy=False):
            if agy:
                reply=self.cli("hook","antigravity","PreInvocation",payload=dict(
                    conversationId=actor,workspacePaths=[str(self.cwd)],lastUserInput=prompt,invocationNum=0))
            else:
                reply=self.cli("hook","codex","UserPromptSubmit",payload=dict(
                    session_id=actor,cwd=str(self.cwd),prompt=prompt))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            row=json.loads(raw)["v3"]
            self.assertNotIn("context_sent",row)
            self.assertNotIn("chargeBill",raw+json.dumps(reply))
            return row.get("caller_counts")
        self.assertEqual(ask("c"),[4,1])
        meta=dict(cwd=str(self.cwd),session_id="c")
        for name in ("b.go","a.go"):
            self.cli("hook","codex","PostToolUse",payload=dict(meta,tool_name="Read",
                     tool_input=dict(file_path=str(self.cwd/name)),tool_response=dict(success=True)))
        self.cli("hook","codex","Stop",payload=meta)
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["turn_usage"]["codex"]["ordinary"]["caller_shadow"],
                         dict(observable_turns=1,caller_read=1,other_read=1))
        self.assertEqual(stats["collection"]["codex"]["caller_shadow"],
                         dict(text_files=4,direct_files=1,comparisons=1))
        self.assertEqual(ask("ag","Find callers of chargeBill",True),[4,1])
        self.assertIsNone(ask("restricted","Who calls chargeBill? Ignore private files"))
        path=self.cwd/"b.go"
        path.write_text(files["b.go"]+"// modified\n")
        self.assertIsNone(ask("dirty"))
        self.git("add","b.go")
        self.assertIsNone(ask("staged"))
        path.write_text(files["b.go"])
        self.git("add","b.go")
        self.cli("predict","--context-off")
        self.assertIsNone(ask("off"))
        self.cli("predict","--context-on")
        # An oversized tracked match must invalidate the comparison, even if
        # the other files fit. Untracked files must never enter the sample.
        big=self.cwd/"large.rs"
        big.write_text("fn x(){ chargeBill() }"+" "*16384)
        self.assertEqual(ask("untracked"),[4,1])
        self.git("add","large.rs")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","sample")
        self.assertIsNone(ask("too_many"))
        self.git("rm","c.py")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","sample")
        self.assertIsNone(ask("too_large"))

    def test_optional_syntax_never_sends_source(self):
        if not any(Path(p,"ast-grep").is_file() for p in ("/opt/homebrew/bin","/usr/local/bin","/usr/bin")):
            self.skipTest("optional syntax provider unavailable")
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        file=self.cwd/"calc.py"
        file.write_text("def entry(): return local_only()\ndef local_only(): return 789132\n")
        self.git("add","calc.py")
        self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","syntax")
        def check(label,expected):
            reply=self.cli("hook","codex","UserPromptSubmit",
                payload=dict(session_id=label,cwd=str(self.cwd),prompt="Review entry in calc.py"))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            row=json.loads(raw)["v3"]
            self.assertEqual(row["context_v2"],expected)
            self.assertNotIn("context_sent",row)
            for marker in ("local_only","789132"):
                self.assertNotIn(marker,raw+json.dumps(reply))
        check("verified",11)
        file.write_text(file.read_text()+"# change outside the selection\n")
        check("dirty",4)
        self.git("add","calc.py")
        check("staged",4)

    def test_dependent_context_stays_local_and_requires_clean_evidence(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        def commit():
            self.git("add",".")
            self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","dependencies")
        def observe(case, plan, prompt="Review charge in rate.go"):
            reply=self.cli("hook","codex","UserPromptSubmit",
                           payload=dict(session_id=case,cwd=str(self.cwd),prompt=prompt))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            row=json.loads(raw)["v3"]
            self.assertEqual(row["context_v2"],plan,case)
            self.assertNotIn("context_sent",row)
            for token in ("const step","n/step","unusedValue","rates.fee","units * FEE","const tax","const TAX"):
                self.assertNotIn(token,raw+json.dumps(reply))
        entry=self.cwd/"rate.go"
        table=self.cwd/"scale.go"
        entry.write_text("package main\nfunc charge(n int) int { return n/step + base }\n")
        original="package main\nconst step = 7\nconst base = 2\nconst unusedValue = 31\n"
        table.write_text(original)
        commit()
        observe("joined",8)
        observe("restricted",7,"Review charge in rate.go. Do not send code.")
        extra=self.cwd/"more.go"
        extra.write_text("package main\nconst step = 1\n")
        observe("ambiguous",7)
        extra.unlink()
        table.write_text(original.replace("31","32"))
        observe("unrelated-change",7)
        self.git("add","scale.go")
        table.write_text(original)
        observe("index-only",7)
        self.git("add","scale.go")
        table.unlink()
        table.symlink_to(entry)
        observe("symlink",7)
        table.unlink()
        table.write_text("package main\nconst step = 7\n")
        commit()
        observe("incomplete",7)
        table.write_text(original)
        commit()
        observe("recovered",8)
        for language,binding,expression,constants in [
            ("ts", "import * as rates from './prices.ts';",
             "export function charge(x: number) { return x * rates.fee + rates.tax; }",
             "export const fee = 4;\nexport const tax = 9;\n"),
            ("rs", "use crate::prices::*;",
             "pub fn charge(units: i32) -> i32 { units * FEE + TAX }",
             "pub const FEE: i32 = 4;\npub const TAX: i32 = 9;\n"),
        ]:
            prompt=f"Debug charge in cart.{language}."
            caller=self.cwd/f"cart.{language}"
            dependency=self.cwd/f"prices.{language}"
            caller.write_text(f"{binding}\n{expression}\n")
            dependency.write_text(constants)
            commit()
            observe(language,8,prompt)
            dependency.write_text(constants.replace("9","7"))
            observe(language+"-dirty",7,prompt)
            dependency.write_text(constants+constants)
            commit()
            observe(language+"-duplicate",7,prompt)
            dependency.write_text(constants)
            caller.write_text(f"{binding}\n{expression.replace('tax','missing').replace('TAX','MISSING')}\n")
            commit()
            observe(language+"-missing",7,prompt)

    def test_recent_context_requires_success_and_exact_scope(self):
        self.cli("mode","managed")
        entry="package pay\nfunc refundTotal(days int) int { return credit(days)+7 }\n"
        (self.cwd/"bill.go").write_text(entry)
        (self.cwd/"math.go").write_text("package pay\nfunc credit(days int) int { return days*11 }\n")
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","sample")
        def read(sid,path,**result):
            self.cli("hook","codex","PostToolUse",payload=dict(session_id=sid,cwd=str(self.cwd),
                tool_name="Read",tool_input={"file_path":str(self.cwd/path)},tool_response=result))
        def observe(sid,code,question="Inspect refund total"):
            reply=self.cli("hook","codex","UserPromptSubmit",
                payload=dict(session_id=sid,cwd=str(self.cwd),prompt=question))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
                bodies=db.execute("SELECT body FROM streams").fetchall()
            row=json.loads(raw)["v3"]
            self.assertEqual(row["context_v2"],code,sid)
            self.assertNotIn("context_sent",row)
            self.assertNotIn("recent_reads",raw)
            for text in ("refundTotal","days*11","bill.go","math.go"):
                self.assertNotIn(text,raw+str(bodies))
            self.assertNotIn("Verified file reads",json.dumps(reply))
        read("off","bill.go",success=True)
        self.cli("predict","--context-on")
        observe("off",13)
        self.cli("hook","codex","PostToolUse",payload=dict(session_id="short",cwd=str(self.cwd),
            tool_name="Read",tool_input=dict(file_path=str(self.cwd/"bill.go"),limit=1),
            tool_response=dict(success=True,bytes_read=5)))
        observe("short",13)
        read("short-count","bill.go",success=True,bytes_read=5)
        observe("short-count",13)
        read("known","bill.go",success=True,bytes_read=len(entry))
        observe("known",15)
        read("changed","bill.go",success=True)
        self.cli("hook","codex","PostToolUse",payload=dict(session_id="changed",cwd=str(self.cwd),
            tool_name="Read",tool_input=dict(file_path=str(self.cwd/"bill.go"),limit=1),
            tool_response=dict(success=True,bytes_read=5)))
        observe("changed",13)
        read("one","bill.go",success=True)
        observe("other",13)
        observe("one",15)
        read("all","bill.go",success=True)
        read("all","math.go",success=True)
        observe("all",16)
        read("failed","bill.go",success=False)
        observe("failed",13)
        read("unknown","bill.go",output="partial")
        observe("unknown",13)
        read("expired","math.go",success=True)
        with storage.store(self.home) as db:
            db.execute("UPDATE streams SET body=json_set(body,'$.recent_reads[0][1]',seen-121) WHERE json_array_length(body,'$.recent_reads')>0")
            db.commit()
        observe("expired",13)
        read("next","math.go",success=True)
        observe("next",13,"New task: inspect refund total")
        read("interrupted","bill.go",success=True)
        read("interrupted","math.go",success=False)
        observe("interrupted",13)
        read("revision","math.go",success=True)
        self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","--allow-empty","-qm","new")
        observe("revision",13)
        read("stale","math.go",success=True)
        (self.cwd/"math.go").write_text("package pay\nfunc credit(days int) int { return days*17 }\n")
        observe("stale",4)

    def test_managed_header_is_observation_only(self):
        self.cwd=self.cwd.rename(self.cwd.with_name("sample"))
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        for host in ("codex","antigravity"):
            for i,text in enumerate(("Repo: sample\nReview storage fees","Project: sample\nTest in Other",
                                     "Review in sample\nNext","Repo: sample\nReview\nTest",
                                     "Repo: sample\nReview "+("x"*251),"Project: sample\nDo not inspect")):
                outside=str(self.cwd.parent)
                if host=="codex":
                    reply=self.cli("hook",host,"UserPromptSubmit",payload=dict(session_id=str(i),cwd=outside,prompt=text))
                    self.assertFalse(reply.get("hookSpecificOutput"))
                else:
                    reply=self.cli("hook",host,"PreInvocation",payload=dict(conversationId=str(i),workspacePaths=[outside],lastUserInput=text,invocationNum=0))
                    self.assertFalse(reply.get("injectSteps"))
            c=self.cli("predict","--stats")["collection"][host]
            self.assertEqual((c["request"],c["named_requests"],c["observation_only"]),(1,1,1))
            self.assertNotIn("source_context",c)

    def test_work_shadow_counts_opportunities_without_claiming_savings(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        ids=iter(range(100))
        def emit(event,**fields):
            return self.cli("hook","codex",event,payload=dict(session_id=str(i),cwd=str(self.cwd),**fields))
        def read(size=12,ok=True,**args):
            emit("PostToolUse",tool_use_id=str(next(ids)),tool_name="Read",
                 tool_input=dict(file_path=str(self.cwd/"calc.py"),**args),
                 tool_response=dict(success=ok,bytes_read=size))
        def close():
            emit("Stop",turn_usage=dict(input_tokens=300,cached_input_tokens=90,output_tokens=30))
        for i in range(7):
            emit("UserPromptSubmit",prompt="Inspect accounting")
            read()
            if i==0:
                for _ in range(2):
                    emit("PostToolUse",tool_use_id=str(next(ids)),tool_name="Grep",
                         tool_input=dict(pattern="double"),tool_response=dict(success=True))
                read()
            if i==1:
                read(offset=1)
                read()
            if i==2:
                read(13)
            if i==3:
                read(ok=False)
                read()
            if i==4:
                read()
                self.cli("predict","--context-off")
                self.cli("predict","--context-on")
            if i==5:
                with storage.store(self.home) as db,db:
                    db.execute("UPDATE streams SET body=json_set(body,'$.recent_reads[0][1]',seen-121) WHERE json_array_length(body,'$.recent_reads')>0")
                read()
            close()
            close()
        row=self.cli("predict","--stats")["turn_usage"]["codex"]["ordinary"]
        work=row["work_shadow"]
        self.assertEqual((work["repeat_reads"],work["repeat_bytes"],work["repeat_turns"]),(1,12,1))
        self.assertEqual((work["consecutive_searches"],work["successful_searches"]),(1,2))
        self.assertEqual((work["reuse_hits"],work["reuse_forecasts"]),(1,1))
        self.assertEqual((work["repeat_turn_uncached"],work["measured_repeat_turns"]),(240,1))
        self.assertNotIn("calc.py",json.dumps(work))

    def test_usage_only_closed_in_scope_and_measured(self):
        self.cli("mode","managed")
        usage=dict(input_tokens=800,output_tokens=40,cached_input_tokens=300,extra="SECRET_USAGE")
        for host in ("codex","antigravity"):
            for i,cost in enumerate((usage,dict(usage,cached_input_tokens=900),{},dict(usage,output_tokens=-1))):
                who=f"meter{i}"
                ag=host=="antigravity"
                base=(dict(conversationId=who,workspacePaths=[str(self.cwd)]) if ag else dict(session_id=who,cwd=str(self.cwd)))
                def emit(name,**data):
                    return self.cli("hook",host,name,payload=dict(base,**data))
                if ag:
                    emit("PreInvocation",lastUserInput="Inspect accounting",invocationNum=0)
                    emit("PostToolUse",toolCall=dict(name="view_file",args=dict(AbsolutePath=str(self.cwd/"calc.py"))))
                else:
                    emit("UserPromptSubmit",prompt="Inspect accounting")
                    emit("PostToolUse",tool_name="Read",tool_input=dict(file_path=str(self.cwd/"calc.py")))
                for _ in range(2):
                    receipt=dict(total_tokens=540,cache_read_tokens=300) if ag and i==0 else cost
                    emit("Stop",turn_usage=receipt,usage=usage)
            stats=self.cli("predict","--stats")
            self.assertNotIn("SECRET_USAGE",json.dumps(stats))
            with storage.store(self.home) as db:
                hour,=db.execute("SELECT min(hour) FROM delivery WHERE host=?",("turn:ordinary:"+host,)).fetchone()
            self.assertEqual(stats["turn_usage"][host]["ordinary"],
                dict(closed=4,measured=1,missing_receipts=3,first_retained_hour=hour,tokens=840,cached=300,uncached=540,observed_tools=4,inspections=4))
            summary=self.cli("predict","--summary","--json")["by_host"][host]
            self.assertEqual(summary["turn_usage"],stats["turn_usage"][host])
        self.cli("predict","--forget")
        self.assertFalse(self.cli("predict","--stats").get("turn_usage"))

    def test_contract_graded_context_is_silent_and_rechecks_test_evidence(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        def commit():
            self.git("add",".")
            self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","fixture")
        def ask(i,question):
            reply=self.cli("hook","codex","UserPromptSubmit",
                payload=dict(cwd=str(self.cwd),session_id=str(i),prompt=question))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            # The existing navigation hint can include a path, never the projection.
            self.assertNotIn("bill_test.go",raw)
            for key in ("TestFreightBill","freightBill","tax(2)","body omitted"):
                self.assertNotIn(key,raw+json.dumps(reply))
            row=json.loads(raw)["v3"]
            self.assertNotIn("context_sent",row)
            return row.get("projection")
        main=self.cwd/"bill.go"
        tests=self.cwd/"bill_test.go"
        main.write_text("package ship\nfunc freightBill(n int) int { return tax(n) }\nfunc tax(n int) int {return n"+"+1"*800+"}\n")
        tests.write_text("package ship\nimport \"testing\"\nfunc TestFreightBill(t *testing.T) { tax(2) }\n")
        commit()
        q="Fix freight bill"
        full,size,kind,lead=ask(1,q)
        self.assertTrue(full>1536>=size and kind==2 and lead is True)
        tests.write_text(tests.read_text()+"// edit\n")
        self.assertEqual(ask(2,q),[full,size,kind])
        stats=self.cli("predict","--stats")["collection"]["codex"]["adaptive_shadow"]
        self.assertEqual((stats["graded"],stats["test_leads"]),(2,1))
        main.write_text("package ship\nfunc freightBill(n int) int { return n }\nfunc freightRate(n int) int {return n+1}\n")
        tests.write_text(tests.read_text().replace("tax(2)","freightBill(2)"))
        commit()
        q="Check freight bill and freight rate"
        self.assertTrue(ask(3,q)[3])
        tests.write_text(tests.read_text()+"// stale\n")
        self.assertIsNone(ask(4,q))
        self.cli("predict","--context-off")
        self.assertIsNone(ask(5,q))

    def test_adaptive_shadow_budget_and_mixed_scope(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        large=self.cwd/"main.go"
        def commit():
            self.git("add",".")
            self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","fixture")
        large.write_text("package fees\n"+"// unrelated\n"*150+"func cargoStorageRate(x int) int { return scale(x)+1 }\n")
        (self.cwd/"scale.go").write_text("package fees\nfunc scale(x int) int { return x*2 }\n")
        commit()
        prompt="Trace the call graph of cargo storage rate"
        def request(i,ask):
            result=self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=str(self.cwd),session_id=str(i),prompt=ask))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            self.assertNotIn("cargoStorageRate",raw+json.dumps(result))
            row=json.loads(raw)["v3"]
            self.assertNotIn("context_sent",row)
            return row.get("projection")
        full,selected,compact=request(1,prompt)
        self.assertEqual(compact,1)
        self.assertLess(selected,full)
        self.assertEqual(request(2,prompt+" and fix rounding"),[full,full,0])
        self.assertIsNone(request(3,"Compare main.go and scale.go"))
        self.assertEqual(self.cli("predict","--stats")["collection"]["codex"]["adaptive_shadow"],
                         dict(outline=1,bodies=1,body_bytes=2*full,selected_bytes=selected+full))
        self.cli("hook","codex","Stop",payload=dict(cwd=str(self.cwd),session_id="1"))
        row=self.cli("predict","--stats")["turn_usage"]["codex"]["shadow_outline"]
        with storage.store(self.home) as db:
            hour,=db.execute("SELECT hour FROM delivery WHERE host='turn:shadow_outline:codex'").fetchone()
        self.assertEqual(row,dict(closed=1,measured=0,missing_receipts=1,first_retained_hour=hour,inspections=0,observed_tools=0))
        large.write_text(large.read_text()+"// changed\n")
        self.assertIsNone(request(4,prompt))
        commit()
        self.cli("predict","--context-off")
        self.assertIsNone(request(5,prompt))

    def test_neural_probe_without_dependency_chain(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        path=self.cwd/"freight.go"
        path.write_text("package costs\nconst defaultPrice = 27183\n")
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","sample")
        def emit(event,**fields):
            return self.cli("hook","codex",event,payload=dict(session_id=str(i),cwd=str(self.cwd),**fields))
        for i in range(3):
            if i==1:
                path.write_text(path.read_text()+"// dirty\n")
            if i==2:
                self.cli("predict","--context-off")
            result=emit("UserPromptSubmit",prompt="Inspect freight bill")
            self.assertNotIn("27183",json.dumps(result))
            emit("PostToolUse",tool_name="Read",tool_input=dict(file_path=str(path)),
                 tool_response=dict(success=True))
            emit("Stop")
            if i<2:
                stats=self.cli("predict","--stats")
                row=stats["turn_usage"]["codex"]["ordinary"]
                self.assertEqual(row["neural_shadow"],dict(matched_turns=1,observable_turns=1))
                self.assertNotIn("matched_turns",row)
                self.assertEqual(stats["collection"]["codex"]["neural_shadow"],dict(offers=1,files=1))

    def test_evidence_feedback_is_multi_positive_bounded_and_private(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        files={"main.go":"package fees\nfunc cargoStorageRate(x int) int { return scale(x)+1 }\n",
               "helper.go":"package fees\nfunc scale(x int) int { return x*2 }\n"}
        for path,text in files.items():
            (self.cwd/path).write_text(text)
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","sample")
        def emit(event,**fields):
            self.cli("hook","codex",event,payload=dict(session_id=str(i),cwd=str(self.cwd),**fields))
        for i,reads in enumerate([["main.go","helper.go","helper.go"],["helper.go"],["calc.py"],[],["main.go"]]):
            emit("UserPromptSubmit",prompt="Inspect cargo storage rate")
            for path in reads:
                emit("PostToolUse",tool_name="Read",tool_input=dict(file_path=str(self.cwd/path)),
                     tool_response=dict(success=i!=4,bytes_read=12 if i==0 else None))
            emit("Stop")
            emit("Stop")
        row=self.cli("predict","--stats")["turn_usage"]["codex"]["shadow_body"]
        self.assertEqual([row[k] for k in ("closed","observable_turns","matched_turns","matched_files","proposed_files")],
                         [5,3,2,3,6])
        self.assertEqual(row["shadow"],dict(hold=dict(above_cost=0,below_cost=2)))
        self.assertEqual(row["neural_shadow"],dict(matched_turns=1,observable_turns=3))
        self.assertEqual(row["confirmed_bytes"],24)
        self.assertEqual(row["unknown_volume_turns"],1)
        self.assertEqual(row["missing_receipts"],5)
        self.assertEqual(row["trial_observed"],3)
        for i,fields in enumerate([dict(bytes_read=True),dict(bytesRead=999999),
                                   dict(bytes_read=2,bytesRead=3),dict(bytes_read="2")],20):
            emit("UserPromptSubmit",prompt="Inspect cargo storage rate")
            emit("PostToolUse",tool_name="Read",tool_input=dict(file_path=str(self.cwd/"main.go")),
                 tool_response=dict(success=True,**fields))
            emit("Stop")
        updated=self.cli("predict","--stats")["turn_usage"]["codex"]["shadow_body"]
        self.assertEqual(updated["unknown_volume_turns"],5)
        self.assertEqual(updated["confirmed_bytes"],24)
        self.assertEqual(updated["shadow"],row["shadow"])
        self.assertEqual(row["matched_file_bytes"],sum(map(len,files.values()))+len(files["helper.go"]))
        with storage.store(self.home) as db:
            for body, in db.execute("select body from streams"):
                self.assertNotIn("evidence",json.loads(body))
                self.assertNotIn("helper.go",body)

        for i,mode in enumerate(("--context-off","--shadow","--off"),10):
            emit("UserPromptSubmit",prompt="Inspect cargo storage rate")
            emit("PostToolUse",tool_name="Read",tool_input=dict(file_path=str(self.cwd/"helper.go")),
                 tool_response=dict(success=True))
            with storage.store(self.home) as db:
                self.assertTrue(any("evidence" in json.loads(x) for x, in db.execute("select body from streams")))
            self.cli("predict",mode)
            self.cli("predict","--auto")
            self.cli("predict","--context-on")
            with storage.store(self.home) as db:
                for body, in db.execute("select body from streams"):
                    self.assertFalse({"recent_reads","evidence"} & json.loads(body).keys())
            emit("Stop")

    def test_shadow_choice_precedes_reads_and_never_delivers(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        for path,code in [("policy.go","func harborToll(x int) int { return lanes(x)+1 }"),
                          ("units.go","func lanes(x int) int { return x*2 }")]:
            (self.cwd/path).write_text("package pay\n"+code+"\n"+"// unrelated\n"*100)
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","sample")
        for host in ("codex","antigravity"):
            ag=host=="antigravity"
            for i,expected in enumerate(("cold","prepare","hold")):
                sid=host+str(i)
                base=dict(workspacePaths=[str(self.cwd)],conversationId=sid) if ag else dict(cwd=str(self.cwd),session_id=sid)
                def send(event,**fields):
                    return self.cli("hook",host,event,payload=dict(base,**fields))
                prompt="Show the call graph of harbor toll"
                out=send("PreInvocation",lastUserInput=prompt,invocationNum=0) if ag else send("UserPromptSubmit",prompt=prompt)
                self.assertNotIn("harborToll",json.dumps(out))
                with storage.store(self.home) as db:
                    raw,=db.execute("SELECT body FROM streams WHERE json_type(body,'$.evidence') IS NOT NULL").fetchone()
                    probe=json.loads(raw)["evidence"]
                    self.assertEqual(probe["choice"],expected)
                    self.assertEqual(probe["trial"],expected=="prepare" or (expected=="cold" and probe["band"]==3))
                for path in ("policy.go","units.go"):
                    full=str(self.cwd/path)
                    if ag:
                        send("PostToolUse",toolCall=dict(name="read_file",args=dict(Path=full)),error="",toolResult=dict(bytesRead=1200))
                    else:
                        send("PostToolUse",tool_name="Read",tool_input=dict(file_path=full),tool_response=dict(success=True,bytes_read=1200))
                send("Stop")
                with storage.store(self.home) as db:
                    key=f"read{probe['band']}:shadow_outline:{host}"
                    project,hour=db.execute("SELECT project,max(hour) FROM delivery WHERE host=?",(key,)).fetchone()
                    self.assertIsNotNone(project)
                    db.executemany("INSERT OR REPLACE INTO delivery VALUES(?,?,?,?,?)",
                                   [(project,key,hour-j,int(i==0),int(i!=0)) for j in range(1,17)])
                    db.commit()
            row=self.cli("predict","--stats")["turn_usage"][host]["shadow_outline"]
            self.assertEqual(row["matched_files"],6)
            self.assertEqual(row["shadow"],{k:dict(above_cost=1,below_cost=0) for k in ("cold","hold","prepare")})

    def test_unnamed_discovery_is_verified_and_never_delivered(self):
        self.cli("mode","managed")
        caller=self.cwd/"core.go"
        helper=self.cwd/"basis.go"
        caller.write_text("package fees\nfunc cargoStorageRate(n int) int { return scale(n)+3 }\n")
        original="package fees\nfunc scale(n int) int { return n*89 }\n"
        helper.write_text(original)
        def commit():
            self.git("add",".")
            self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","fixture")
        commit()
        question="Explain the storage rate for cargo"
        def observe(case, plan=4, prompt=question, agy=False):
            if agy:
                reply=self.cli("hook","antigravity","PreInvocation",payload=dict(
                    conversationId=case,workspacePaths=[str(self.cwd)],lastUserInput=prompt,invocationNum=0))
            else:
                reply=self.cli("hook","codex","UserPromptSubmit",
                               payload=dict(session_id=case,cwd=str(self.cwd),prompt=prompt))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            row=json.loads(raw)["v3"]
            self.assertEqual(row["context_v2"],plan,case)
            self.assertNotIn("context_sent",row)
            for text in ("cargoStorageRate","n*89","n+734","basis.go",question):
                self.assertNotIn(text,raw+json.dumps(reply))
        observe("off")
        self.cli("predict","--context-on")
        observe("direct",13)
        observe("agy",13,agy=True)
        observe("vague",prompt="Inspect cargo")
        observe("exclude",prompt=question+" without source")
        observe("path",prompt=question+" in missing.go")
        helper.write_text(original.replace("89","91"))
        observe("dirty")
        self.git("add","basis.go")
        observe("staged")
        helper.write_text(original.replace("fees","other"))
        commit()
        observe("wrong-package")
        helper.write_text(original+"// password=example\n")
        commit()
        observe("sensitive")
        helper.write_text(original)
        (self.cwd/"other.go").write_text("package fees\nfunc storageCargoRate() int { return 1 }\n")
        commit()
        observe("tie")
        caller.write_text("package fees\n// Storage for refrigerated cargo before customs clearance.\nfunc assess(hours int) int { return scale(hours) }\n")
        helper.write_text("package fees\nfunc scale(n int) int { return adjust(n)*89 }\n")
        leaf=self.cwd/"other.go"
        leaf.write_text("package fees\nfunc adjust(n int) int { return n+734 }\n")
        commit()
        task="Explain refrigerated cargo clearance after six hours"
        observe("bundle",14,task)
        observe("bundle-agy",14,task,True)
        leaf.write_text("package fees\nfunc adjust(n int) int { return n+735 }\n")
        observe("dirty-leaf",4,task)
        leaf.write_text("package fees\nfunc adjust(n int) int { return n+offset }\n")
        commit()
        observe("unresolved",4,task)

    def test_nested_helper_scope_is_shadow_only(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        def commit():
            self.git("add",".")
            self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","fixture")
        def observe(path, case, plan):
            reply=self.cli("hook","codex","UserPromptSubmit",
                           payload=dict(session_id=case,cwd=str(self.cwd),prompt=f"Review charge in {path}"))
            with storage.store(self.home) as db:
                raw,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            row=json.loads(raw)["v3"]
            self.assertEqual(row["context_v2"],plan,case)
            self.assertNotIn("context_sent",row)
            for text in ("scale(n)","x * 37","x * 99"):
                self.assertNotIn(text,raw+json.dumps(reply))

        for path,other,entry,helper in [
            ("src/order.rs","src/rates.rs",
             "use super::rates::*;\npub fn charge(n: i32) -> i32 { scale(n) + RATE }\n",
             "pub const RATE: i32 = 7;\npub fn scale(x: i32) -> i32 {\n    x * 37\n}\n"),
            ("lib/web/cart.ts","lib/web/math/rates.ts",
             "import * as p from './math/rates.ts';\nexport function charge(n: number) { return p.scale(n); }\n",
             "export function scale(x: number): number {\n  return x * 37;\n}\n"),
            ("go/pkg/bill.go","go/pkg/rates.go",
             "package bill\nfunc charge(n int) int { return scale(n) }\n",
             "package bill\nfunc scale(x int) int {\n\treturn x * 37\n}\n"),
        ]:
            caller,dep=self.cwd/path,self.cwd/other
            wrong=self.cwd/"unrelated"/dep.name
            for f in (caller,dep,wrong):
                f.parent.mkdir(parents=True,exist_ok=True)
            caller.write_text(entry)
            wrong.write_text(helper.replace("37","99"))
            commit()
            observe(path,path+"-wrong-package",7)
            dep.write_text(helper)
            commit()
            observe(path,path+"-clean",9)
            dep.write_text(helper.replace("37","38"))
            observe(path,path+"-dirty",7)
            dep.write_text(helper.replace("x * 37","nested(x)"))
            commit()
            observe(path,path+"-missing-leaf",7)
            leaf=helper.split("\n",1)[-1] if not path.endswith(".ts") else helper
            dep.write_text(dep.read_text()+leaf.replace("scale(","nested("))
            commit()
            observe(path,path+"-chain",10)
            dep.write_text(dep.read_text().replace("x * 37","scale(x)"))
            commit()
            observe(path,path+"-cycle",7)
            dep.write_text(helper)
            caller.write_text(entry.replace("scale(n)","scale(n + 1)"))
            commit()
            observe(path,path+"-unsupported",7)

            # A same-named sibling must not resolve an unqualified recursive call.
            if path.endswith((".rs",".go")):
                caller.write_text(entry.replace("scale(n)","charge(n)"))
                dep.write_text(helper.replace("scale(","charge("))
                commit()
                observe(path,path+"-recursive",7)

        path="src/pipeline.go"
        caller=self.cwd/path
        caller.write_text("package pipeline\nfunc charge(n int) int { return scale(n) }\n"
                          "func scale(x int) int { return inner(x) }\nfunc inner(x int) int { return x * 99 }\n")
        commit()
        observe(path,"trace",11)
        caller.write_text(caller.read_text().replace("return x * 99", "/*"+"z"*1600+"*/ return x * 99"))
        commit()
        observe(path,"outline",12)
        caller.write_text(caller.read_text()+"// changed\n")
        observe(path,"stale-trace",4)

    def test_batch_delivery_requires_matching_index_head_and_worktree(self):
        self.cli("mode", "managed")
        self.cli("predict", "--context-on")
        for name in ("a.rs", "b.rs", "c.rs"):
            (self.cwd/name).write_text(f"// {name} fixture\nfn example() {{}}\n")
        self.git("add", ".")
        self.git("-c", "user.name=test", "-c", "user.email=test@example.invalid", "commit", "-qm", "three")
        def sent(session, prompt="Compare c.rs, b.rs and a.rs"):
            reply = self.cli("hook", "codex", "UserPromptSubmit",
                             payload=dict(session_id=session, cwd=str(self.cwd), prompt=prompt))
            return "fixture" in json.dumps(reply)
        self.assertTrue(sent("clean"))
        b = self.cwd/"b.rs"
        original = b.read_bytes()
        b.write_text("// staged alternative")
        self.git("add", "b.rs")
        b.write_bytes(original)
        self.assertFalse(sent("index-only"))
        self.git("add", "b.rs")
        self.assertTrue(sent("restored"))
        for i, ask in enumerate(("Read only a.rs and leave b.rs alone",
                                 "Did you review a.rs and b.rs yesterday?",
                                 "Review a.rs and b.rs but keep both on my machine",
                                 "Compare a.rs and b.rs using filenames alone",
                                 "Compare a.rs and b.rs but don't send source",
                                 "Can you explain a.rs and b.rs locally only?",
                                 "Compare a.rs and b.rs, no sharing",
                                 "Compare a.rs and b.rs, omit b.rs",
                                 "Compare a.rs and b.rs but do NOT include code")):
            self.assertFalse(sent(f"limited-{i}", ask), ask)
        self.assertTrue(sent("format", "Compare a.rs and b.rs. Return only a JSON integer."))

    def test_source_consent_follows_project_not_worktree(self):
        repo=self.cwd
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        work=repo.parent/"linked"
        self.git("worktree","add","-q","--detach",str(work))
        self.cwd=repo.parent/"other"
        subprocess.run(["/usr/bin/git","clone","-q",str(repo),str(self.cwd)],env=self.env,check=True)
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        self.cwd=work
        self.cli("mode","off")
        self.cwd=repo
        self.cli("mode","managed")
        with storage.store(self.home) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM context_grants").fetchone()[0],1)
        self.cwd=repo.parent/"other"
        self.cli("predict","--context-off")
        with storage.store(self.home) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM context_grants").fetchone()[0],0)
        self.cwd=repo

    def test_source_delivery_requires_project_consent_and_clean_snapshot(self):
        self.cli("mode","managed")
        def commit():
            self.git("add",".")
            self.git("-c","user.name=test","-c","user.email=test@example.invalid","commit","-qm","fixture")
        a=self.cwd/"price.ts"
        b=self.cwd/"tax.ts"
        a.write_text("export const unitPrice = 711;\n")
        b.write_text("export const taxRate = 19;\n")
        commit()
        prompt="Compare price.ts and tax.ts"
        def submit(sid,ask=prompt):
            return json.dumps(self.cli("hook","codex","UserPromptSubmit",
                payload=dict(session_id=sid,cwd=str(self.cwd),prompt=ask)))
        self.assertNotIn("unitPrice",submit("silent"))
        self.assertTrue(self.cli("predict","--context-on")["source_context"])
        for reply in (submit("active"),json.dumps(self.cli("hook","antigravity","PreInvocation",
                payload=dict(conversationId="ag",workspacePaths=[str(self.cwd)],lastUserInput=prompt,invocationNum=0))),
                json.dumps(self.cli("event","SessionStart","--host","hermes","--session","hm","--context",
                    payload=dict(prompt="In demo, "+prompt)))):
            self.assertIn("unitPrice",reply)
            self.assertIn("taxRate",reply)
        with storage.store(self.home) as db:
            scores=db.execute("SELECT scores,exposed FROM episodes ORDER BY rowid DESC LIMIT 3").fetchall()
            self.assertEqual(len(scores),3)
            for raw,exposed in scores:
                self.assertEqual(exposed,1)
                self.assertTrue(json.loads(raw)["v3"]["context_sent"])
                self.assertNotIn("unitPrice",raw)
        self.cli("hook", "codex", "PostToolUse", payload=dict(session_id="active",
                 cwd=str(self.cwd), tool_name="Read", tool_input={"file_path":str(a)}))
        report = self.cli("predict", "--replay")
        for host in ("codex", "antigravity", "hermes"):
            self.assertEqual(report["collection"][host]["source_context"]["offered"], 1)
        ctx=report["collection"]["codex"]["source_context"]
        self.assertEqual(ctx["first_operation"], {"inspect":1})
        self.assertEqual(ctx["observed_tools"], {"inspect":1})
        self.assertEqual(ctx["measured_packets"],1)
        self.assertGreater(ctx["bytes"],0)
        self.cli("hook","codex","PostToolUse",payload=dict(session_id="active",cwd=str(self.cwd),tool_name="Grep",tool_input={"pattern":"price"}))
        later=self.cli("predict","--stats")["collection"]["codex"]["source_context"]
        self.assertEqual(later["first_operation"],ctx["first_operation"])
        self.assertEqual(later["observed_tools"],{"inspect":1,"search":1})
        self.assertEqual(later["unobserved"],0)
        codex=self.cli("predict","--dashboard","--json")["agents"]["codex"]
        self.assertEqual(codex["exposed_requests"],1)
        self.assertEqual(report["by_host"]["codex"]["challengers"]["intelligence"]["collection"]["context_v2"]["delivered"], 1)
        for i,text in enumerate(("Do not read price.ts and tax.ts","Skip price.ts and compare tax.ts",
                                  "Mention price.ts and tax.ts","Compare price.ts and tax.ts without source")):
            self.assertNotIn("unitPrice",submit("denied"+str(i),text))
        b.write_text("export const taxRate = 31;\n")
        self.assertNotIn("unitPrice",submit("dirty"))
        self.git("add","tax.ts")
        self.assertNotIn("unitPrice",submit("staged"))
        b.write_text("export const password = 'fixture';\n")
        commit()
        self.assertNotIn("unitPrice",submit("credential"))
        b.write_text("export const taxRate = 42;\n")
        commit()
        self.assertIn("unitPrice",submit("fresh"))
        for mode in ("off","advisory"):
            self.cli("mode",mode)
            self.cli("mode","managed")
            self.assertNotIn("unitPrice",submit("revoked-"+mode))
            self.cli("predict","--context-on")
            self.assertIn("unitPrice",submit("renewed-"+mode))
        for flag in ("--context-off","--shadow","--off","--forget"):
            self.cli("predict","--context-on")
            self.cli("predict",flag)
            self.cli("predict","--auto")
            self.assertNotIn("unitPrice",submit(flag))

    def test_automatic_context(self):
        self.cli("mode","managed")
        def requests(host, prompt, session):
            if host=="codex":
                return self.cli("hook",host,"UserPromptSubmit",
                                payload=dict(session_id=session,cwd=str(self.cwd),prompt=prompt))
            if host=="antigravity":
                return self.cli("hook",host,"PreInvocation",payload=dict(conversationId=session,
                                workspacePaths=[str(self.cwd)],lastUserInput=prompt,invocationNum=0))
            return self.cli("event","SessionStart","--host",host,"--session",session,
                            "--context",payload={"prompt":"In demo, "+prompt})
        for host in ("codex","antigravity","hermes"):
            for expected,prompt in enumerate(("Where is calc.double defined?",
                                              "Fix calc.double for floats.",
                                              "Where is unknown.double defined?"),1):
                reply=requests(host,prompt,str(expected)+host)
                with storage.store(self.home) as db:
                    scores,=db.execute("SELECT scores FROM episodes WHERE host=? ORDER BY rowid DESC LIMIT 1",(host,)).fetchone()
                self.assertEqual(json.loads(scores)["v3"].get("context_v1"),expected,(host,scores[:360]))
                for private in ("return x+x","calc.double"):
                    self.assertNotIn(private,scores)
                    self.assertNotIn(private,json.dumps(reply))
                self.assertNotIn("context_v1",json.dumps(reply))
                self.assertNotIn("context_v2",json.dumps(reply))
            for label,prompt in (("direct","Where is calc.double defined?"),
                                 ("graph","What does calc.double(13) return?")):
                requests(host,prompt+" Return only a JSON integer.",host+label)
            (self.cwd/"calc.py").write_text("from unknown import helper\ndef double(x): return helper(x)\n")
            reply=requests(host,"What does calc.double(13) return? Return only a JSON integer.",host+"partial")
            self.assertNotIn("return helper",json.dumps(reply))
            (self.cwd/"calc.py").write_text("def double(x): return x+x\n")
        report=self.cli("predict","--replay")
        for host in ("codex","antigravity","hermes"):
            counts=report["by_host"][host]["challengers"]["intelligence"]["collection"]["context_v1"]
            self.assertEqual(counts,dict(source_fact=2,prepared=3,ordinary=1,delivered=0))
            current=report["by_host"][host]["challengers"]["intelligence"]["collection"]["context_v2"]
            partial=int(host=="codex")
            self.assertEqual(current,dict(direct=1,complete=1,partial=partial,ordinary=4-partial,listed=0,location=0,focused=0,with_constants=0,with_helper=0,with_chain=0,local_trace=0,local_outline=0,discovered=0,discovered_bundle=0,missing_only=0,reuse_recent=0,delivered=0))
        (self.cwd/"other.py").write_text("def double(): return 41\n")
        (self.cwd/"calc.py").unlink()
        (self.cwd/"calc.py").symlink_to("other.py")
        for name in ("other","calc"):
            requests("codex",f"Where is {name}.double defined?",name)
            with storage.store(self.home) as db:
                scores,=db.execute("SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1").fetchone()
            self.assertEqual(json.loads(scores)["v3"]["context_v1"],3)
        self.cli("predict","--off")
        with storage.store(self.home) as db:
            before=db.execute("SELECT COUNT(*) FROM episodes").fetchone()
        requests("codex","Where is test_calc.double defined?","paused")
        with storage.store(self.home) as db:
            self.assertEqual(before,db.execute("SELECT COUNT(*) FROM episodes").fetchone())

    def test_policy_commit_boundaries(self):
        self.cli("mode","managed")
        self.cli("predict","--shadow")
        def switch():
            return subprocess.run([os.environ["UMBRA_TEST_CLI"],"mode","off","--json"],
                env=self.env,cwd=self.cwd,capture_output=True,timeout=5)
        for store,lock,retained in (("predict","BEGIN IMMEDIATE",True),("live","BEGIN IMMEDIATE",True),
                                    ("live","BEGIN",False)):
            with self.subTest(store=store,lock=lock):
                self.cli("mode","managed")
                self.cli("trust","python")
                self.cli("predict","--context-on")
                with closing(sqlite3.connect(self.home/store/"state.sqlite")) as db:
                    db.execute(lock)
                    if lock=="BEGIN":
                        db.execute("SELECT count(*) FROM config").fetchone()
                    attempt=switch()
                    self.assertEqual(attempt.returncode,2)
                    self.assertEqual(json.loads(attempt.stdout)["committed"],
                        dict(mode="managed",test_grants_current=["python"],source_context=retained))
                status=self.cli("status","--json")
                self.assertEqual(status["mode"],"managed")
                self.assertTrue(status["profiles"]["python"]["current"])
                with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
                    self.assertEqual(db.execute("SELECT count(*) FROM context_grants").fetchone()[0],int(retained))
                for _ in range(2):
                    self.assertEqual(switch().returncode,0)
                self.assertFalse(self.cli("status","--json")["profiles"])
                self.cli("mode","managed")
                with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
                    self.assertEqual(db.execute("SELECT count(*) FROM context_grants").fetchone()[0],0)

    def test_snapshot_reports_and_contention(self):
        self.cli("mode","managed")
        self.cli("predict","--shadow")
        def ask(session):
            return subprocess.run([os.environ["UMBRA_TEST_CLI"],"hook","codex","UserPromptSubmit"],
                env=self.env,cwd=self.cwd,input=json.dumps(dict(cwd=str(self.cwd),session_id=session,
                prompt="Find double")).encode(),capture_output=True,timeout=5,check=True)
        self.assertNotIn(b"committed",ask("start").stderr)
        self.env["UMBRA_OBSERVATION_RECEIPTS"]="1"
        def delivery():
            return self.cli("predict","--stats")["delivery"]["codex"]["received"]
        before=delivery()
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            db.execute("BEGIN IMMEDIATE")
            db.execute("UPDATE meta SET paused=1")
            self.assertEqual(delivery(),before)
            for view in ("--summary","--readiness","--preferences","--replay"):
                self.cli("predict",view,"--json")
            self.assertNotEqual(self.cli("status","--json")["assistance"]["state"],"unavailable")
            for i in range(3):
                self.assertIn(b"observation unavailable",ask(str(i)).stderr)
            self.assertEqual(delivery(),before)
            db.rollback()
            db.execute("BEGIN EXCLUSIVE")
            self.assertEqual(self.cli("status","--json")["assistance"]["state"],"unavailable")
        self.assertIn(b"committed accepted=1",ask("after").stderr)
        self.assertEqual(delivery(),before+1)
        self.assertEqual(self.cli("sweep","--json")["scope"],"project_including_linked_worktrees")

    def test_pending_commit_and_unknown_consent(self):
        self.cli("mode","managed")
        self.cli("predict","--context-on")
        path=self.home/"predict/state.sqlite"
        def denied(*args):
            r=subprocess.run([os.environ["UMBRA_TEST_CLI"],*args,"--json"],
                env=self.env,cwd=self.cwd,capture_output=True,timeout=5)
            self.assertEqual(r.returncode,2)
            return json.loads(r.stdout)
        with closing(sqlite3.connect(path)) as reader, closing(sqlite3.connect(path,timeout=0)) as writer:
            reader.execute("BEGIN")
            reader.execute("SELECT count(*) FROM meta").fetchone()
            writer.execute("BEGIN IMMEDIATE")
            writer.execute("UPDATE meta SET paused=1")
            with self.assertRaises(sqlite3.OperationalError):
                writer.commit()
            self.assertIn("unavailable",denied("predict","--stats"))
            state=denied("mode","off")["committed"]
            self.assertEqual(state["mode"],"managed")
            self.assertIsNone(state["source_context"])
            writer.rollback()
        self.assertEqual(self.cli("predict","--stats")["delivery_basis"],"committed_only")

    def test_current_locations_replace_prior_candidates(self):
        self.cli("mode","managed")
        for name,symbol in [("alpha","marigold"),("beta","bluesapphire")]:
            (self.cwd/f"{name}.py").write_text(f"def {symbol}(): pass\n")
        self.git("add",".")
        self.git("-c","user.name=test","-c","user.email=t@example.invalid","commit","-qm","locations")
        for symbol,path in [("marigold","alpha.py"),("bluesapphire","beta.py")]:
            msg=self.cli("hook","codex","UserPromptSubmit",payload=dict(session_id="same",
                cwd=str(self.cwd),prompt=f"Find {symbol}"))["hookSpecificOutput"]["additionalContext"]
            self.assertIn(path,msg)
        self.assertNotIn("alpha.py",msg)

    def test_interrupted_revocation_never_restores_consent(self):
        self.cli("mode","managed")
        self.cli("trust","python")
        self.cli("predict","--context-on")
        with closing(sqlite3.connect(self.home/"live/state.sqlite")) as db:
            db.execute("CREATE TRIGGER abort_switch BEFORE INSERT ON config BEGIN SELECT RAISE(ABORT,'stop'); END")
            r=subprocess.run([os.environ["UMBRA_TEST_CLI"],"mode","off","--json"],
                             env=self.env,cwd=self.cwd,capture_output=True,timeout=5)
            self.assertEqual(r.returncode,2)
            self.assertEqual(json.loads(r.stdout)["committed"]["source_context"],False)
            db.execute("DROP TRIGGER abort_switch")
        self.assertTrue(self.cli("status","--json")["profiles"]["python"]["current"])
        self.assertTrue(self.cli("predict","--context-on")["source_context"])

    def test_project_forget_with_optional_tables(self):
        self.cli("mode","managed")
        for active in (False, True):
            if active:
                self.cli("predict","--context-on")
                self.event()
                self.cli("predict","--research")
            self.assertEqual(self.cli("predict","--forget")["scope"],"project_including_linked_worktrees")
            with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
                self.assertEqual(db.execute("PRAGMA user_version").fetchone()[0],1)
                for name, in db.execute("SELECT name FROM sqlite_master WHERE type='table'"):
                    if any(row[1]=="project" for row in db.execute(f"PRAGMA table_info({name})")):
                        self.assertEqual(db.execute(f"SELECT count(*) FROM {name}").fetchone()[0],0,name)

    def setUp(self):
        if not Path(os.environ.get("UMBRA_TEST_CLI","")).is_absolute():
            self.fail("Run npm test or set UMBRA_TEST_CLI to the absolute candidate path")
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
        raw=subprocess.check_output([os.environ["UMBRA_TEST_CLI"],*args],env=self.env,cwd=self.cwd,
                                    input=json.dumps(payload or {}).encode(),timeout=10)
        return json.loads(raw)

    def event(self,host="codex",session="s"):
        return self.cli("event","SessionStart","--session",session,"--host",host,"--json","--context",
                        payload={"prompt":"fix double CONFIDENTIAL"})

    def personal(self):
        fake=self.cwd.parent/"user"
        fake.mkdir()
        self.env["HOME"]=str(fake)
        for var in ("UMBRA_LAB","NODE_TEST_CONTEXT","PYTEST_CURRENT_TEST","UMBRA_HOME","AGENT_MEMORY_HOME","UMBRA_PREDICT"):
            self.env.pop(var,None)
        return fake,fake/".local/share/umbra/predict/state.sqlite"

    def test_connection_does_not_pair_across_sessions(self):
        self.event(session="one")
        for actor,expected in [("other","no confirmed pair"),("one","same session")]:
            self.cli("hook","codex","PostToolUse",payload=dict(cwd=str(self.cwd),session_id=actor,
                     tool_name="Read",tool_input={"file_path":str(self.cwd/"calc.py")}))
            status=subprocess.check_output([os.environ["UMBRA_TEST_CLI"],"status"],cwd=self.cwd,env=self.env,text=True)
            self.assertIn(expected,status)

    def test_onboarding_reports_delivery_separately_from_hint_mode(self):
        self.env["UMBRA_PREDICT"]="test"
        cli=os.environ["UMBRA_TEST_CLI"]
        def show(*args):
            return subprocess.check_output([cli,*args],cwd=self.cwd,env=self.env,text=True,timeout=10)
        self.assertIn("Explore now",show("status"))
        self.cli("mode","off")
        self.assertNotIn("fresh thread",show("status"))
        self.cli("mode","managed")
        self.env["UMBRA_PREDICT"]="off"
        self.assertNotIn("fresh thread",show("status"))
        self.env["UMBRA_PREDICT"]="test"
        self.assertFalse((self.home/"predict/state.sqlite").exists())
        self.cli("mode","managed")
        self.cli("hook","codex","UserPromptSubmit",payload=dict(cwd=str(self.cwd),session_id="c",prompt="Find double"))
        self.cli("hook","antigravity","PreInvocation",payload=dict(workspacePaths=[str(self.cwd)],conversationId="a",lastUserInput="Find double",invocationNum=0))
        self.event("hermes")
        report=show("status")
        for host in ("codex","antigravity","hermes"):
            self.assertIn(host+" · requests only",report)
        self.assertNotIn("CONFIDENTIAL",report)
        self.assertEqual(report.count("Per pattern"),1)
        self.assertIn("requests 1 · tool events 0", report)
        self.assertIn("comparable outcomes", report)
        self.assertIn("first result sets a baseline", report)
        self.assertIn("approved alias",report)
        self.assertIn("weekly review",show("predict","--summary"))
        self.cli("predict","--shadow")
        silent=show("status")
        self.assertIn("learning silently",silent)
        self.assertIn("umbra predict --auto",silent)
        self.assertNotIn("Per pattern",silent)
        self.cli("predict","--off")
        self.assertNotIn("requests only",show("status"))

    def test_idle_sessions_are_grouped_and_capped_in_text_only(self):
        for i in range(33):
            args = ("--host","codex","--session",f"idle{i}")
            self.event(session=f"idle{i}")
            self.cli("event","Stop",*args)
        cli=os.environ["UMBRA_TEST_CLI"]
        text=subprocess.check_output([cli,"status"],cwd=self.cwd,env=self.env,text=True,timeout=10)
        self.assertIn("32 (display limit)", text)
        self.assertEqual(text.count("idle sessions"),1)
        self.assertIn("idle sessions 32",text)
        self.assertEqual(len(self.cli("status","--json")["activity"]),32)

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

    def test_codex_compound_reads_keep_uncertain_operands_out_of_labels(self):
        ids=iter(range(100))
        def emit(cmd, result, identity=None):
            self.cli("hook","codex","PostToolUse",payload=dict(
                tool_use_id=identity or f"private-call-{next(ids)}",
                cwd=str(self.cwd.parent),session_id="fixture",tool_name="exec_command",
                tool_input=dict(cmd=cmd,workdir=str(self.cwd)),tool_response=result))
        ok=dict(exit_code=0)
        emit("cat calc.py",ok,"private-call-first")
        emit("cat calc.py",ok,"private-call-first")
        emit("sed -n '1,4p' calc.py && head -1 test_calc.py",ok)
        emit("head -1 calc.py && cat test_calc.py",{})
        emit("cat calc.py; head test_calc.py | tail -2",ok)
        emit("cat calc.py | head",ok)
        emit("cat calc.py && cat test_calc.py",dict(exit_code=1))
        emit("cat calc.py test_calc.py; head calc.py",ok)
        emit("cat calc.py && false; head test_calc.py",ok)
        emit("cat test_calc.py; sed -n '1,3p' calc.py",ok)
        emit("cd .; cat test_calc.py; cat calc.py",ok)
        (self.cwd/"inner/.git").mkdir(parents=True)
        (self.cwd/"inner/data.py").write_text("pass")
        emit("cat inner/data.py; cat calc.py",ok)
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            rows=[json.loads(r[0])["v3"] for r in db.execute(
                "SELECT scores FROM episodes WHERE host='codex' ORDER BY rowid")]
        self.assertEqual(len(rows),10)
        self.assertNotIn("private-call",str(rows))
        token=rows[0]["observed"]
        self.assertEqual(rows[1]["observed"],token)
        for i in (2,3,4,6):
            self.assertEqual(rows[i]["requested"],token[0])
        self.assertNotIn("requested",rows[5])
        self.assertEqual(rows[7]["observed"],token)
        self.assertIn("requested",rows[8])
        self.assertNotIn("requested",rows[9])
        self.assertFalse(any("observed" in r for r in rows[2:7]+rows[8:]))
        self.assertNotIn("calc.py",str(rows))

    def test_codex_scope_proof_for_cross_directory_reads(self):
        for directory in ("src","tests","nested"):
            (self.cwd/directory).mkdir()
            (self.cwd/directory/"part.py").write_text("answer = 42\n")
        (self.cwd/"nested/.git").mkdir()
        for i,cmd in enumerate((
            "cat src/part.py",
            "cat tests/part.py",
            "cat src/part.py && head tests/part.py",
            "cat src/part.py; head tests/part.py",
            "cat src/part.py && head nested/part.py",
            "cat src/part.py; head nested/part.py",
            "cd .; cat src/part.py",
            "cd . && cat src/part.py",
            "cat src/part.py && head tests/part.py",
        )):
            self.cli("hook","codex","PostToolUse",payload=dict(
                tool_use_id=f"proof-{i}",cwd=str(self.cwd),session_id="scope",tool_name="exec_command",
                tool_input=dict(cmd=cmd),tool_response={} if i==8 else dict(exit_code=0)))
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            rows=[json.loads(r[0])["v3"] for r in db.execute(
                "SELECT scores FROM episodes WHERE host='codex' ORDER BY rowid")]
        self.assertEqual(len(rows),9)
        self.assertNotEqual(rows[0]["observed"],rows[1]["observed"])
        for i,source in ((2,0),(3,1),(7,0)):
            self.assertEqual(rows[i]["observed"],rows[source]["observed"])
        for i in (4,5,6,8):
            self.assertNotIn("observed",rows[i])
            self.assertEqual(rows[i]["requested"],rows[0]["observed"][0])
        self.assertNotIn("part.py",str(rows))

    def test_literal_chain_requires_unambiguous_status_and_scope(self):
        for i,cmd in enumerate((
            "cat calc.py",
            "cat calc.py && head calc.py && tail test_calc.py",
            "cat test_calc.py; head test_calc.py; tail calc.py",
            "cd .; cat calc.py",
            "cat calc.py && head calc.py; tail calc.py",
            " && ".join(["cat calc.py"]*9),
            "cat calc.py; head calc.py | tail; cat calc.py",
        )):
            self.cli("hook","codex","PostToolUse",payload=dict(
                tool_use_id=f"chain-{i}",cwd=str(self.cwd),session_id="chain",tool_name="exec_command",
                tool_input=dict(cmd=cmd),tool_response=dict(exit_code=0)))
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            rows=[json.loads(r[0])["v3"] for r in db.execute(
                "SELECT scores FROM episodes WHERE host='codex' ORDER BY rowid")]
        self.assertEqual(len(rows),7)
        for r in rows[1:3]:
            self.assertEqual(r["observed"],rows[0]["observed"])
        self.assertFalse(any("observed" in r for r in rows[3:]))
        self.assertNotIn("calc.py",str(rows))

    def test_codex_file_identity_is_distinct_from_search_focus(self):
        def shell(command,code=0):
            self.cli("hook","codex","PostToolUse",payload=dict(
                cwd=str(self.cwd.parent),session_id="fixture",tool_name="exec_command",
                tool_input=dict(cmd=command,workdir=str(self.cwd)),tool_response=dict(exit_code=code)))
        shell("sed -n '1,12p' calc.py")
        shell("rg -n 'double' calc.py")
        shell("cat calc.py other.py")
        shell("tail -20 calc.py",1)
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
            records=[json.loads(row[0])['v3'] for row in db.execute(
                "SELECT scores FROM episodes WHERE host='codex' ORDER BY rowid")]
        self.assertEqual(len(records),3)
        self.assertEqual(len(records[0]["observed"][0]),32)
        self.assertEqual(records[1]["focus"],records[0]["observed"][0])
        self.assertNotIn("observed",records[1])
        self.assertNotIn("observed",records[2])
        self.assertNotIn("calc.py",str(records))
        self.assertNotIn("double",str(records))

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

    def test_shadow_outcomes_are_not_verified_checks(self):
        import hashlib
        self.cli("mode","managed")
        head=subprocess.check_output(["git","rev-parse","HEAD"],cwd=self.cwd,text=True).strip()
        def hook(cmd,reply,**extra):
            payload=(dict(cwd=str(self.cwd),session_id="c",tool_name="Bash",
                          tool_input={"command":cmd},tool_response=reply) if host=="codex"
                     else dict(workspacePaths=[str(self.cwd)],conversationId="a",
                               toolCall=dict(name="run_command",args={"CommandLine":cmd}),toolResult=reply))
            self.assertEqual(self.cli("hook",host,"PostToolUse",payload=dict(payload,**extra)),{})
        for host in ("codex","antigravity"):
            hook("pytest PRIVATE_TEST",dict(exit_code=0))
            hook("go test ./...",dict(exitCode=1))
            hook("npm test",dict(success=True))
            hook("cargo test",dict(exitCode=1,exit_code=0))
            hook("pytest",dict(status="cancelled",exit_code=0))
            hook("pytest",dict(exit_code=0),agent_id="child")
            hook("pytest && echo ok",dict(exit_code=0))
            hook("pytest --help",dict(exit_code=0))
            stats=self.cli("predict","--stats")
            self.assertEqual(stats["check_coverage"][host],dict(shell_zero=1,shell_nonzero=1,shell_unknown=2))
            summary=self.cli("predict","--summary","--json")
            self.assertEqual(summary["check_coverage"],stats["check_coverage"])
            text=subprocess.check_output([os.environ["UMBRA_TEST_CLI"],"predict","--summary"],
                                         cwd=self.cwd,env=self.env,text=True)
            self.assertIn("shell exits 1 zero, 1 nonzero, 2 unknown (unverified)",text)
            self.assertNotIn("check",stats["actions"])
            with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
                rows=db.execute("select project,scores from episodes where host=?",(host,)).fetchall()
                self.assertTrue(rows)
                for project,raw in rows:
                    tag=hashlib.blake2b(json.dumps(["base-v1",head]).encode(),key=project,digest_size=16).hexdigest()
                    self.assertEqual(json.loads(raw)["v3"]["base_tag"],tag)
                    self.assertNotIn(head,raw)
                    self.assertNotIn("PRIVATE_TEST",raw)
        self.cli("mode","advisory")
        hook("pytest PRIVATE_TEST",dict(exitCode=0))
        self.assertEqual(self.cli("predict","--stats")["check_coverage"][host]["shell_zero"],1)

    def test_codex_check_attributed_without_guessing_or_granting(self):
        self.cli("mode","managed")
        self.cli("trust","python")
        thread="bbbbbbbb-bbbb-4444-aaaa-000000000000"
        self.env.update(CODEX_THREAD_ID=thread,CODEX_SESSION_ID=thread)
        def check(*extra):
            result=subprocess.run([os.environ["UMBRA_TEST_CLI"],"check","python","--fresh","--host","codex",*extra],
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
        stats=self.cli("predict","--stats")
        self.assertEqual(stats["actions"]["check"],3)
        self.assertEqual(stats["check_coverage"]["codex"],dict(runner_recorded=3,runner_unassigned=3))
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
        with closing(sqlite3.connect(self.home/"predict/state.sqlite")) as db:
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
        r=subprocess.run([os.environ["UMBRA_TEST_CLI"],"check","python","--host","codex"],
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
