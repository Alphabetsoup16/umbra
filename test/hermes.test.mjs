import { cli } from "./isolated-git.mjs";
import test from "node:test";
import {execFileSync} from "node:child_process";
import {fileURLToPath} from "node:url";

test("Hermes standalone adapter scopes tools, coordination, lookup and lesson storage",()=>{
  const root=fileURLToPath(new URL("../",import.meta.url));
  execFileSync("python3",["-IB","-c",String.raw`
import importlib.util,json,os,sys,subprocess,tempfile
from pathlib import Path
from unittest.mock import patch
src=Path(sys.argv[1])
class Registry:
    def __init__(self):
        self.tools={}
        self.hooks={}
    def register_tool(self,name,toolset,handler,schema):
        assert name not in self.tools and toolset=="hermes-umbra"
        assert schema["parameters"]["additionalProperties"] is False
        self.tools[name]=handler
    def register_hook(self,event,fn):
        assert event not in self.hooks
        self.hooks[event]=fn

with tempfile.TemporaryDirectory() as tmp:
    home=Path(tmp).resolve()
    cli=home/".local/bin/umbra"
    cli.parent.mkdir(parents=True)
    cli.symlink_to(sys.argv[2])
    os.environ.update(HOME=str(home),HERMES_HOME=str(home))
    for name in ("UMBRA_COORD","UMBRA_HOME","AGENT_MEMORY_HOME"):
        os.environ.pop(name,None)
    repo=home/"fixture"
    repo.mkdir()
    def git(*args):
        subprocess.check_call(["git",*args],cwd=repo)
    git("init","-q")
    (repo/"compute.py").write_text("def compute_total(n): return n+1\n")
    (repo/"test_compute.py").write_text("compute_total(2)\n")
    git("add",".")
    git("-c","user.email=test@example.invalid","-c","user.name=Test","commit","-qm","fixture")
    spec=importlib.util.spec_from_file_location("bridge",src/"integrations/hermes/hermes-umbra/__init__.py")
    mod=importlib.util.module_from_spec(spec)
    sys.modules[spec.name]=mod
    with patch("subprocess.Popen",side_effect=AssertionError):
        spec.loader.exec_module(mod)
        empty=Registry()
        mod.register(empty)
        assert not empty.tools and not empty.hooks
        config=home/"umbra.json"
        config.write_text(json.dumps({"repositories":{"demo":str(repo),"second":str(home/"missing")}}))
        config.chmod(0o644)
        try:mod.register(empty)
        except ValueError:pass
        else:raise AssertionError("public config")
        config.chmod(0o600)
        ctx=Registry()
        mod.register(ctx)
        assert set(ctx.tools)=={"umbra_search","umbra_status","repo_symbol","repo_map"}
        assert set(ctx.hooks)=={"pre_llm_call","post_tool_call","post_llm_call"}
    def call(name="umbra_search",repo="demo",**args):
        return json.loads(ctx.tools[name](dict(repo=repo,**args)))
    start=ctx.hooks["pre_llm_call"]
    stop=ctx.hooks["post_llm_call"]
    with patch("subprocess.Popen",side_effect=AssertionError):
        for q in ["demo and second","Not a repo","demo no tools",
                  "compare demo.ts and fees.ts","inspect lib/demo","inspect demo/index.ts",
                  "see demo@example.test","look in demo.other"]:
            assert not start("s","t",1,q)
        for args in [dict(repo="other"),dict(query="--all"),dict(mode="history",query="x"),
                     dict(mode="evidence",query="x"),dict(mode="trust"),dict(limit=True),dict(command="check"),dict(query="compute_total",UMBRA_HOME=str(home))]:
            assert "error" in call(**args)
        assert "error" in call("repo_map",path="../")
        assert "error" in call("repo_symbol",symbol="--all")
        with patch.dict(os.environ,{"UMBRA_COORD":"off"}):
            assert not start("s","t",1,"find compute_total in demo")
            assert call("umbra_status")=={"mode":"off"}
    with patch.object(mod.Client, "activity", return_value="hint") as activity:
        assert start("s","t",7,"Compare demo.ts and fees.ts in second.") == {"context":"hint"}
        assert activity.call_args.args[0]=="second"
        stop("s","t",7)
    for marker in ("UMBRA_HOME","AGENT_MEMORY_HOME"):
        custom=home/marker
        with patch.dict(os.environ,{marker:str(custom)}):
            start("s","t",1,"find compute_total in demo")
            stop("s","t",1)
            assert (custom/"live/state.sqlite").is_file()
            assert not (custom/"predict/state.sqlite").exists()
            assert not (home/".local/share/umbra/live/state.sqlite").exists()
    assert call(query="compute_total")["matches"][0]["path"]=="compute.py"
    assert call(query="compute_total",mode="similar")["matches"]
    assert call(mode="evidence")["matches"]==[]
    assert call("repo_symbol",symbol="compute_total")["counts"]["call"]==1
    assert call("repo_map")["eligible"]==2
    assert "context" in start("s","t",2,"find compute_total in demo SENTINEL")
    ctx.hooks["post_tool_call"]("umbra_search","s","t",2)
    ctx.hooks["post_tool_call"]("repo_evidence","s","t",2)
    stop("s","t",2)
    with patch("subprocess.Popen",side_effect=AssertionError):
        stop("s","t",2)
    store=home/".local/share/umbra/predict/state.sqlite"
    assert not store.exists(), "Node test marker was dropped by Hermes"
    # Simulate normal operation entirely inside the disposable HOME.
    assert mod._HOME == home
    with patch.dict(os.environ,{"HOME":str(home),"PATH":os.environ["PATH"]},clear=True):
        for marker in ("UMBRA_LAB","UMBRA_HOME","AGENT_MEMORY_HOME","PYTEST_CURRENT_TEST","UMBRA_PREDICT"):
            with patch.dict(os.environ,{marker:"off" if marker=="UMBRA_PREDICT" else "fixture"}):
                start("s","t",3,"find compute_total in demo")
                stop("s","t",3)
                assert not store.exists(),marker
        start("s","t",4,"find compute_total in demo SENTINEL")
        observe=ctx.hooks["post_tool_call"]
        observe("repo_map","s","t",4,args={"repo":"second"})
        observe("repo_map","s","t",4,args={"repo":"demo"},result={"repo":"second"})
        observe("repo_map","s","t",4,args={"repo":"demo"},status="failed")
        observe("repo_map","s","t",4)
        observe("umbra_search","s","t",4,args={"repo":"demo"})
        observe("repo_evidence","s","t",4,result='{"repo":"demo"}')
        stop("s","t",4)
        report=json.loads(subprocess.check_output([str(cli),"predict","--stats","--json"],cwd=repo))
        assert report["collection"]["hermes"]["coverage"]=="observed",report
        assert report["collection"]["hermes"]["tool"]==2
        assert b"SENTINEL" not in store.read_bytes()
        import sqlite3
        start("s","t",5,"Review compute in demo")
        args={"repo":"demo","path":"compute.py"}
        observe("repo_evidence","s","t",5,args=args,result={**args,"excerpt":"PRIVATE_TEXT"})
        observe("repo_symbol","s","t",5,args=args,result={"repo":"demo","matches":[{"path":"compute.py"}]})
        stop("s","t",5)
        with sqlite3.connect(store) as db:
            receipts=[json.loads(s)["v3"] for s, in db.execute("select scores from episodes where host='hermes'")]
        token=next(r["observed"][0] for r in receipts if r.get("observed"))
        assert len(token)==32 and any(r.get("focus")==token and not r.get("observed") for r in receipts)
        assert "compute.py" not in str(receipts) and "PRIVATE_TEXT" not in str(receipts)
        for path in ("../compute.py","/compute.py","compute.py"):
            events=[]
            mod.observe_tool(events,"repo_evidence",dict(args,path=path),dict(args,path="other.py",excerpt="text"))
            assert len(events[0])==2
        events=[]
        mod.observe_tool(events,"repo_map",args,{"success":False,"error":"PRIVATE_TEXT"})
        mod.observe_tool(events,"repo_symbol",args,{"is_error":True})
        mod.observe_tool(events,"repo_map",args,{"success":True},status="blocked")
        mod.observe_tool(events,"repo_map",args,{"exit_code":0})
        assert [e[1:] for e in events]==[["tool_error"],["search",True]]
        for i in range(15):
            mod.observe_tool(events,"repo_evidence" if i%2==0 else "repo_map",args,{})
        assert len(events)==16 and all(e[1]!="tool_error" for e in events)
        start("s","t",6,"Review compute in demo")
        for path in ("untracked.py","credentials.py","sensitive.env","../file.py"):
            entry={"repo":"demo","path":path}
            observe("repo_evidence","s","t",6,args=entry,result={**entry,"excerpt":"PRIVATE_TEXT"})
        stop("s","t",6)
        with sqlite3.connect(store) as db:
            assert db.execute("select count(*) from episodes where host='hermes' and json_array_length(scores,'$.v3.observed')=1").fetchone()[0]==1
    result=call("umbra_status")
    assert result["checkpoint"]["host"]=="hermes" and result["activity"][0]["state"]=="idle",result
    assert "SENTINEL" not in json.dumps(result)
    assert not result["checks"] and not result["activity"][0]["writer"]
    db=home/".local/share/umbra/live/state.sqlite"
    assert b"SENTINEL" not in db.read_bytes()
    notes=mod.lessons.Lessons(home,clock=lambda:1000)
    assert notes.save(str(repo),"correction","Check boundaries","fixture")
    assert not notes.save(str(repo),"correction","secret token","fixture")
    assert notes.recall(str(repo),"boundaries") and not notes.recall("second","boundaries")
    notes.clock=lambda:1000+90*86400
    assert not notes.recall(str(repo),"boundaries")
    repo.rename(home/"moved")
    repo.symlink_to(home/"moved")
    assert "error" in call(query="compute_total")
`,root,cli],{stdio:"pipe",env:{...process.env,GIT_CONFIG_GLOBAL:"/dev/null",GIT_CONFIG_NOSYSTEM:"1"}});
});

// Run each Python suite separately so module imports and mocks cannot leak.
for (const suite of ["test_learning.py", "test_scratch.py", "test_execution.py"]) {
  test(`Hermes offline · ${suite}`, () => {
    const path = fileURLToPath(new URL(`./${suite}`, import.meta.url));
    execFileSync("python3", ["-IB", path], {timeout: 60_000, stdio: "inherit"});
  });
}

test("Desktop report is read-only, bounded, cross-project and redacted",()=>{
  execFileSync("python3",["-IB","-c",String.raw`
import json, os, sqlite3, subprocess, sys, tempfile, time
from pathlib import Path
with tempfile.TemporaryDirectory() as directory:
    root = Path(directory).resolve()
    home = root/"state"
    def report(ok=True):
        p = subprocess.run([sys.argv[1],"predict","--dashboard","--json"], cwd=root,
            env=dict(HOME=str(root),UMBRA_HOME=str(home),PATH="/usr/bin:/bin"),capture_output=True)
        assert (p.returncode==0)==ok, p.stderr
        assert b"PRIVATE" not in p.stdout
        return json.loads(p.stdout)
    assert report()["state"]=="empty" and not home.exists()
    home.mkdir(mode=0o700)
    def create(name):
        folder=home/name
        folder.mkdir(mode=0o700)
        file=folder/"state.sqlite"
        file.touch(mode=0o600)
        return sqlite3.connect(file)
    db=create("predict")
    db.executescript("""
        CREATE TABLE meta(paused);
        INSERT INTO meta VALUES(0);
        CREATE TABLE assistance(id,enabled);
        INSERT INTO assistance VALUES(1,1);
        CREATE TABLE episodes(host,action,seen,exposed,outcome,scores);
        CREATE TABLE streams(host,seen,body);
    """)
    now=int(time.time())
    trial=[[True,False,True,True,False,True],True,True,True,[False,True]]
    def add(host="codex",action="edit",age=10,exposed=0,linked=False,raw=None):
        payload=dict(ensemble_v1=trial,next=[[1,0,4]],workflow=[[0,1,92],[1,0,55]],
            v3=dict(assigned=True,origin="request",linked=linked,sid="PRIVATE",
                preferences=[["instruction","read_only"],["correction","PRIVATE"]]))
        db.execute("INSERT INTO episodes VALUES(?,?,?,?,?,?)",
            (host,action,now-age,exposed,"failed",raw or json.dumps(payload)))
    add()
    add(action="check",linked=True)
    add(exposed=1)
    add(age=604802)
    add(age=-600)
    add(host="PRIVATE")
    add(host="claude",raw='{"ensemble_v1":[[0],1,0,0,0],"next":[[8,2,4]]}')
    add(host="hermes",raw="PRIVATE")
    add(host="antigravity",action="PRIVATE")
    def stream(exposed,age=1):
        db.execute("DELETE FROM streams")
        db.execute("INSERT INTO streams VALUES(?,?,?)",("codex",now-age,
            json.dumps(dict(closed=False,exposed=exposed,picks=dict(next="search",workflow="PRIVATE")))))
        db.commit()
    stream(False)
    history=create("history")
    history.execute("CREATE TABLE turn_checkpoints(harness,turn_num,created_at,changed_files)")
    history.execute("INSERT INTO turn_checkpoints VALUES('codex',7,datetime('now'),'PRIVATE/migrations/1.sql, tests/PRIVATE.py, Cargo.lock, Cargo.toml')")
    history.commit()
    history.close()
    path=home/"predict/state.sqlite"
    before=path.read_bytes()
    out=report()
    assert before==path.read_bytes()
    assert out["schema"]==1 and out["mode"]=="automatic"
    c=out["agents"]["codex"]
    assert c["decisions"]["dependencies"]["count"]==1
    assert "tests" in c["decisions"]["schema"]["alongside"] and c["decisions"]["tests"]["turn"]==7
    assert c["checks"]["failed"]["count"]==1 and not c["picks"]
    assert (c["events"],c["graded"],c["exposed"],c["change_hits"])==(3,2,1,2)
    assert c["hits"]["selected"]==2 and c["hits"]["repeat"]==0
    assert c["direct"]==c["linked"]==1 and c["signals"]=={"read_only":{"instruction":1}}
    assert c["horizons"]=={"next":[2,2],"workflow":[2,4]}
    assert not out["agents"]["claude"]["graded"] and out["skipped"]==2
    stream(True)
    assert report()["agents"]["codex"]["picks"]=={"next":"search"}
    db.execute("UPDATE assistance SET enabled=0")
    db.commit()
    assert not report()["agents"]["codex"]["picks"]
    db.execute("UPDATE meta SET paused=1")
    db.executemany("INSERT INTO episodes VALUES('hermes','inspect',?,0,NULL,'{}')",[(now-1,)]*10001)
    db.commit()
    assert report()["limited"] and report()["mode"]=="paused"
    db.execute("BEGIN EXCLUSIVE")
    report(False)
    db.close()
    path.chmod(0o644)
    report(False)
    path.chmod(0o600)
    path.rename(home/"linked")
    path.symlink_to(home/"linked")
    report(False)
`,cli],{timeout:15000})
})
