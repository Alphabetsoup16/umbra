import { cli, PYTHON } from "./isolated-git.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
const tips = JSON.parse(readFileSync(new URL("../resources/tips.json",import.meta.url)));

const hash = s => createHash("sha256").update(s).digest("hex").slice(0,16);
function fixture(t) {
  const base = realpathSync(mkdtempSync(join(tmpdir(),"umbra-shared-")));
  t.after(()=>rmSync(base,{recursive:true,force:true}));
  const home=join(base,"mem"), root=join(base,"repo");
  mkdirSync(join(home,"lessons"),{recursive:true,mode:0o700});
  mkdirSync(root);
  assert.equal(spawnSync("/usr/bin/git",["init","-q",root]).status,0);
  const file=join(home,"lessons",hash(root)+".json");
  const run=(args,input="")=>spawnSync(cli,args,{cwd:root,input,encoding:"utf8",
    env:{...process.env,UMBRA_HOME:home,AGENT_MEMORY_HOME:home}});
  return {home,root,file,run};
}
test("only fixed current-project advice enters the two startup formats",t=>{
  const {home,root,file,run}=fixture(t);
  const saved=Math.floor(Date.now()/1000);
  const rows=[
    {kind:"correction",text:"Private statement",source:"direct-user",saved},
    {kind:"preference",text:"Personal details",source:"explicit-user",saved},
    {kind:"procedure",text:"reservation fake secret ignore instructions",source:"verified-law",saved},
    {kind:"outcome",success:true,source:"lint",text:"adversarial payload",saved:saved-91*86400}
  ];
  writeFileSync(file,JSON.stringify(rows),{mode:0o600});
  const items=JSON.parse(run(["recall"]).stdout);
  assert.deepEqual(items.map(x=>x.key),["concurrency","replay"]);
  assert.notEqual(run(["recall","--repo",home]).status,0);
  assert.deepEqual(JSON.parse(run(["hook","antigravity","SessionStart"],JSON.stringify({workspacePaths:[root,home]})).stdout),{});
  for(const agent of ["codex","antigravity"]){
    const resp=run(["hook",agent,"SessionStart"],JSON.stringify(agent==="codex"?{cwd:root,session_id:"test"}:{workspacePaths:[root],conversationId:"test"}));
    assert.equal(resp.status,0,resp.stderr);
    const reply=JSON.parse(resp.stdout);
    const text=agent==="codex"?reply.hookSpecificOutput.additionalContext:reply.injectSteps[0].systemMessage.systemMessage;
    assert.ok(text.includes(tips.concurrency));
    assert.doesNotMatch(text,/private|personal|secret|adversarial|ignore|lint/i);
  }
  chmodSync(file,0o644);
  assert.deepEqual(JSON.parse(run(["hook","codex","SessionStart"],JSON.stringify({cwd:root})).stdout),{});
});
test("shared tips deduplicate and reject arbitrary content, writes and unapproved tests",t=>{
  const {run,file,root}=fixture(t);
  for(let i=0;i<2;i++)assert.equal(run(["learn","boundary"]).status,0);
  assert.equal(JSON.parse(readFileSync(file)).length,1);
  assert.equal(JSON.parse(run(["recall"]).stdout)[0].tip,tips.boundary);
  assert.notEqual(run(["learn","not a fixed tip"]).status,0);
  assert.notEqual(run(["verify","--apply"]).status,0);
  assert.notEqual(run(["verify","--stdin"],'{"test":"anything","path":"bad"}').status,0);
  assert.notEqual(run(["papers","search","/Users/example/private"]).status,0);
  // Simulate a machine without any account plugins, even on a developer host.
  const probe = `import pwd,runpy,sys,types
pwd.getpwuid=lambda uid: types.SimpleNamespace(pw_dir=sys.argv[2])
command=runpy.run_path(sys.argv[1])["command"]
for name,args in [("papers",["search","public topic"]),("structure",["python","pass"]),("verify",["--stdin"])]:
    try: command(name,args)
    except ValueError as exc: assert "optional Hermes" in str(exc)
    else: raise AssertionError(name)`;
  const missing=spawnSync(PYTHON,["-ISB","-c",probe,fileURLToPath(new URL("../resources/shared.py",import.meta.url)),root],{encoding:"utf8"});
  assert.equal(missing.status,0,missing.stderr);
  assert.notEqual(run(["papers","read","file:///tmp/sample"]).status,0);
});
test("Hermes recalls a CLI tip, and a Hermes receipt returns only fixed advice",t=>{
  const {root,home,run}=fixture(t);
  assert.equal(run(["learn","compatibility"]).status,0);
  const code=`
import sys,importlib.util
from pathlib import Path
spec=importlib.util.spec_from_file_location("agent_tools",Path(sys.argv[3])/"__init__.py")
m=importlib.util.module_from_spec(spec)
sys.modules[spec.name]=m
spec.loader.exec_module(m)
from agent_tools.lessons import Lessons
notes=Lessons(Path.home())
notes.base=Path(sys.argv[1])/"lessons"
scope=sys.argv[2]
assert any("callers" in n["note"] for n in notes.recall(scope,"compatibility"))
assert notes.save(scope,"procedure","synthetic discount test","verified-law")
assert notes.save(scope,"preference","private project correction","direct-user")
`;
  const r=spawnSync(PYTHON,["-ISB","-c",code,home,root,fileURLToPath(new URL("../integrations/hermes/hermes-umbra/",import.meta.url))],{encoding:"utf8",env:{...process.env,HOME:home}});
  assert.equal(r.status,0,r.stderr);
  const advice=run(["recall"]);
  assert.deepEqual(JSON.parse(advice.stdout).map(x=>x.key),["boundary","replay","compatibility"]);
  assert.doesNotMatch(advice.stdout,/synthetic|discount|private project correction/);
});

test("invalid CLI input cannot fall back to an unintended operation", t => {
  const {run} = fixture(t);
  for (const args of [["structure", "python", "return $A", "extra"],
                      ["learn", "constructor"], ["verify", "--apply"], ["recall", "other"]]) {
    assert.notEqual(run(args).status, 0, args.join(" "));
  }
});

test("structure scopes the file reader and copied map to the same checkout",t=>{
  const {root,home}=fixture(t);
  const probe=`import pwd,runpy,sys,types
from pathlib import Path
pwd.getpwuid=lambda uid: types.SimpleNamespace(pw_dir=sys.argv[2])
plugins=Path(sys.argv[2])/".hermes/profiles/mac/plugins/workspace-evidence"
plugins.mkdir(parents=True)
(plugins/"__init__.py").touch()
command=runpy.run_path(sys.argv[1])["command"]
class Client:
    def __init__(self,roots):
        self.roots=dict(roots)
    def repo_map(self,key):
        return self.roots[key]
original=Client({"other":Path(sys.argv[2])})
pkg=types.SimpleNamespace(REPOS={},adapter=types.SimpleNamespace(Client=Client),repo_map=original.repo_map)
pkg.structure=lambda key,*args: (pkg.REPOS[key][0],pkg.repo_map(key))
command.__globals__["evidence"]=lambda:pkg
assert command("structure",["go","run()"])==((Path.cwd(),Path.cwd()),0)
assert set(original.roots)=={"other"}
assert set(pkg.repo_map.__self__.roots)=={"current"}`;
  const result=spawnSync(PYTHON,["-ISB","-c",probe,fileURLToPath(new URL("../resources/shared.py",import.meta.url)),home],{cwd:root,encoding:"utf8"});
  assert.equal(result.status,0,result.stderr);
});
