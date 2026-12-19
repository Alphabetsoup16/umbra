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
        for q in ["demo and second","Not a repo","demo no tools"]:
            assert not start("s","t",1,q)
        for args in [dict(repo="other"),dict(query="--all"),dict(mode="history",query="x"),
                     dict(mode="evidence",query="x"),dict(mode="trust"),dict(limit=True),dict(command="check"),dict(query="compute_total",UMBRA_HOME=str(home))]:
            assert "error" in call(**args)
        assert "error" in call("repo_map",path="../")
        assert "error" in call("repo_symbol",symbol="--all")
        with patch.dict(os.environ,{"UMBRA_COORD":"off"}):
            assert not start("s","t",1,"find compute_total in demo")
            assert call("umbra_status")=={"mode":"off"}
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
