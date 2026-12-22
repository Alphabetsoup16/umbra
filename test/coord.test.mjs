import { cli, PYTHON } from "./isolated-git.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import {spawnSync,execFileSync,execFile} from "node:child_process";
import {mkdtempSync,rmSync,writeFileSync,readFileSync,realpathSync,symlinkSync,mkdirSync} from "node:fs";
import {join} from "node:path";
import {tmpdir} from "node:os";

function fixture(t,body="self.assertEqual(double(2),4)") {
  const dir=realpathSync(mkdtempSync(join(process.env.UMBRA_LAB || tmpdir(),"umbra-pilot-")));
  t.after(()=>rmSync(dir,{recursive:true,force:true}));
  const cwd=join(dir,"repo"), home=join(dir,"state");
  mkdirSync(cwd);
  const env={...process.env,UMBRA_HOME:home};
  const git=(...args)=>execFileSync("git",args,{cwd,encoding:"utf8"}).trim();
  const write=(file,data)=>writeFileSync(join(cwd,file),data);
  git("init","-q","-b","main");
  git("config","user.email","lab@example.invalid");
  git("config","user.name","Lab");
  write("calc.py","def double(n): return n*2\n");
  write("client.py","from calc import double\nanswer=double(4)\n");
  write("test_calc.py","import unittest,time\nfrom calc import double\nclass T(unittest.TestCase):\n def test_edge(self):\n  time.sleep(0.8)\n  "+body+"\n");
  git("add","calc.py","client.py","test_calc.py");
  git("commit","-qm","synthetic");
  function run(args,code=0,input={},root=cwd){
    const r=spawnSync(cli,args[0]==="status"?[...args,"--json"]:args,{cwd:root,env,input:JSON.stringify(input),encoding:"utf8"});
    assert.equal(r.status,code,args.join(" ")+" "+r.stdout+r.stderr);
    return JSON.parse(r.stdout);
  }
  const asyncRun=args=>new Promise((resolve,reject)=>execFile(cli,args,{cwd,env},(err,out,stderr)=>{
    try{resolve({...JSON.parse(out),rc:err?.code??0});}catch{reject(Error(out+stderr));}
  }));
  run(["mode","managed"]);
  return {cwd,home,dir,write,git,run,asyncRun};
}
const alice=["--host","codex","--session","c1"];
const bob=["--host","antigravity","--session","a1"];
test("race for a checkout, read concurrently, fence stale releases and guard reviewed contents",async t=>{
  const {run,asyncRun,git,write}=fixture(t);
  const pair=await Promise.all([alice,bob].map(id=>asyncRun(["claim",...id,"calc.py"])));
  assert.deepEqual(pair.map(p=>p.rc).sort(),[0,2]);
  const i=pair.findIndex(p=>p.rc===0), mine=[alice,bob][i], gen=String(pair[i].generation);
  const reader=run(["event","--host","hermes","--session","h1","SessionStart"]);
  assert.equal(reader.activity.length,3);
  assert.equal(reader.activity.filter(a=>a.writer).length,1);
  run(["release",...mine,"--generation",gen]);
  const next=run(["claim",...mine,"calc.py"]);
  assert.ok(next.generation>Number(gen));
  run(["release",...mine,"--generation",gen],2);
  write("calc.py","def double(n): return n+n\n");
  git("add","calc.py");
  const guard=["guard",...mine,"--generation",String(next.generation)];
  const hash=run(guard).review;
  assert.equal(run([...guard,"--expect",hash]).matched,true);
  write("calc.py","def double(n): return 0\n");
  run([...guard,"--expect",hash],2);
  git("add","calc.py");
  run([...guard,"--expect",hash],2);
  write("human.txt","preserve\n");
  git("add","human.txt");
  run(guard,2);
  assert.equal(git("diff","--cached","--name-only"),"calc.py\nhuman.txt");
  run(["release",...mine,"--generation",String(next.generation)],2);
  const review=run(["review","double"]);
  assert.ok(review.candidates.matches.some(m=>m.untouched&&m.path==="client.py"));
  assert.equal(review.test_evidence,"unknown");
});
test("actual hook envelopes, renamed paths, sibling directory, no prompt leakage or cross-project claims",t=>{
  const {run,cwd,dir,home}=fixture(t);
  const input={session_id:"c1",cwd,tool_name:"apply_patch",prompt:"CONFIDENTIAL",tool_input:{input:"*** Update File: calc.py\n*** Move to: new.py\n"}};
  const a={conversationId:"a1",workspacePaths:[cwd],toolCall:{name:"edit_file",args:{Path:join(cwd,"calc.py")}}};
  assert.match(run(["hook","codex","SessionStart"],0,input).hookSpecificOutput.additionalContext,/reuse/);
  assert.match(run(["hook","antigravity","SessionStart"],0,a).injectSteps[0].systemMessage.systemMessage,/codex/);
  run(["hook","codex","PreToolUse"],0,input);
  assert.equal(run(["hook","antigravity","PreToolUse"],0,a,dir).decision,"deny");
  assert.equal(readFileSync(join(home,"live/state.sqlite")).includes("CONFIDENTIAL"),false);
  const alias=join(dir,"alias");
  symlinkSync(cwd,alias);
  assert.equal(run(["status"],0,{},alias).activity.length,2);
  const other=fixture(t);
  assert.equal(run(["status"],0,{},other.cwd).activity.length,0);
  run(["mode","off"]);
  assert.equal(run(["hook","antigravity","PreToolUse"],0,a).decision,"allow");
});
for(const [name,body,code] of [["success",undefined,0],["failure","self.fail()",1],["skipped","self.skipTest('skip')",2]]){
  test("only simultaneous trusted suites share "+name,async t=>{
    const {run,asyncRun}=fixture(t,body);
    run(["check","python"],2);
    run(["trust","python"]);
    const jobs=await Promise.all(["codex","antigravity","hermes"].map(h=>asyncRun(["check","python","--host",h])));
    assert.equal(new Set(jobs.map(j=>j.id)).size,1);
    assert.equal(jobs.filter(j=>j.source==="executed").length,1);
    assert.ok(jobs.every(j=>j.rc===code&&j.tests===1));
    if(name==="success"){
      const [job]=run(["status"]).jobs;
      const observers=jobs.filter(j=>j.source==="observed").length;
      assert.equal(observers,2);
      trace(t,"Checks",[
        {state:{phase:"Idle"}},
        {action:"Start",state:{job:job.id}},
        ...Array.from({length:observers},()=>({action:"Join",state:{}})),
        {action:"Publish",state:{phase:job.state==="passed"?"Passed":"invalid",published:job.id,joined:observers}},
      ]);
    }
    const evidence=run(["search","--evidence",String(jobs[0].id),"--json"]);
    assert.deepEqual(evidence.matches.map(r=>r.locations),code===1?[[{path:"test_calc.py",line:4}]]:[]);
    if (code===1) assert.match(run(["status"]).guidance,/Historical failure #.*test_calc.py/);
    assert.equal(run(["check","python"],code).source,"executed");
  });
}
test("mid-run changes invalidate evidence, resource contention and independent fresh checks",async t=>{
  const {run,asyncRun,write}=fixture(t);
  run(["trust","python"]);
  const first=asyncRun(["check","python","--resource","port-8123"]);
  const second=asyncRun(["check","python","--fresh"]);
  for(let n=0;n<10&&run(["status"]).jobs.length<2;n++) await new Promise(r=>setTimeout(r,25));
  assert.match(run(["check","python","--fresh","--resource","port-8123"],2).unavailable,/busy/);
  write("new.txt","changed");
  const both=await Promise.all([first,second]);
  assert.ok(both.every(j=>j.rc===2));
  run(["check","python"],2);
});
test("stale lease recovery requires matching generation and clean checkout",t=>{
  const {run,home,write,cwd}=fixture(t);
  const old=String(run(["claim",...alice,"calc.py"]).generation);
  run(["recover","--generation",old],2);
  execFileSync(PYTHON,["-ISB","-c","import sqlite3,sys; db=sqlite3.connect(sys.argv[1]); db.execute('update leases set seen=0'); db.commit()",join(home,"live/state.sqlite")]);
  assert.deepEqual(run(["status"]).stale_claims,[Number(old)]);
  run(["claim",...bob,"calc.py"],2);
  write("pending.txt","human");
  run(["recover","--generation",old],2);
  rmSync(join(cwd,"pending.txt"));
  run(["recover","--generation",old]);
  const replacement=run(["claim",...bob,"calc.py"]).generation;
  assert.ok(replacement>Number(old));
  trace(t,"Writer",[
    {state:{phase:"Free"}},
    {action:"Claim",state:{generation:Number(old)}},
    {action:"Expire",state:{phase:"Expired"}},
    {action:"Edit",state:{dirty:true}},
    {action:"Edit",state:{dirty:false}},
    {action:"Recover",state:{phase:"Free"}},
    {action:"Claim",state:{generation:replacement}},
  ]);
  run(["release",...alice,"--generation",old],2);
});
test("fresh check cannot inherit trust across commits or ignore hidden inputs",t=>{
  const {run,git,write,cwd}=fixture(t);
  run(["trust","python"]);
  write(".env","example");
  run(["check","python"],2);
  rmSync(join(cwd,".env"));
  write("calc.py","def double(n):return n+n\n");
  git("add","calc.py");
  git("commit","-qm","new revision");
  assert.match(run(["check","python"],2).unavailable,/untrusted/);
});
test("a stale worker cannot publish after losing a job",async t=>{
  const {run,asyncRun,home}=fixture(t);
  run(["trust","python"]);
  const worker=asyncRun(["check","python"]);
  for(let i=0;i<10&&!run(["status"]).jobs.length;i++) await new Promise(r=>setTimeout(r,20));
  execFileSync(PYTHON,["-ISB","-c","import sqlite3,sys,time; db=sqlite3.connect(sys.argv[1]); db.execute('update jobs set seen=?',(time.time()-60,)); db.commit()",join(home,"live/state.sqlite")]);
  assert.equal((await worker).rc,2);
  assert.equal(run(["status"]).jobs[0].state,"stale");
  run(["sweep"]);
  assert.equal(run(["status"]).jobs.length,1);
  assert.equal(run(["sweep","--apply"]).removed,0);
  assert.equal(run(["status"]).jobs[0].state,"abandoned");
});
test("no silent success with a missing receipt, unsafe storage or redirected file",t=>{
  const {cwd,home,run}=fixture(t,"import os; os._exit(0)");
  run(["trust","python"]);
  assert.equal(run(["check","python"],2).state,"invalid");
  symlinkSync(join(cwd,"calc.py"),join(cwd,"alias.py"));
  assert.ok(run(["claim",...alice,"alias.py"],2).blocked);
  const db=join(home,"live/state.sqlite");
  rmSync(db);
  symlinkSync(join(cwd,"client.py"),db);
  assert.ok(run(["status"],2).unavailable);
  assert.ok(run(["claim",...alice,"calc.py"],2).unavailable);
});

test("empty expected digest must not succeed",t=>{
  const {run,git,write}=fixture(t);
  const {generation}=run(["claim",...alice,"calc.py"]);
  write("calc.py","def double(n): return n+n\n");
  git("add","calc.py");
  run(["guard",...alice,"--generation",String(generation),"--expect",""],2);
});
test("a writer stays visible in the bounded context after multiple readers arrive",t=>{
  const {run}=fixture(t);
  run(["claim",...alice,"calc.py"]);
  for(let i=0;i<33;i++)run(["event","--host","hermes","--session","reader"+i,"SessionStart"]);
  const status=run(["status"]);
  assert.match(status.guidance,/codex active writer/);
  assert.ok(status.activity.slice(0,8).some(s=>s.writer));
});
test("a suite with only an expected failure is not a verified pass",t=>{
  const {run,git,write}=fixture(t);
  write("test_calc.py","import unittest\nclass T(unittest.TestCase):\n @unittest.expectedFailure\n def test_edge(self): self.fail()\n");
  git("add","test_calc.py");
  git("commit","-qm","known failure");
  run(["trust","python"]);
  run(["check","python"],2);
});
test("an empty resource must not bypass resource coordination",t=>{
  const {run}=fixture(t);
  run(["trust","python"]);
  run(["check","python","--resource",""],2);
});

test("Codex command-shaped patches reserve the checkout, but shell text does not",t=>{
  const {run,cwd}=fixture(t);
  const input={session_id:"c1", cwd, tool_name:"apply_patch",
    tool_input:{command:"*** Begin Patch\n*** Update File: calc.py\n*** Move to: next.py\n*** End Patch"}};
  run(["hook","codex","PreToolUse"],0,{...input,tool_name:"Bash"});
  assert.equal(run(["status",...alice]).generation,null);
  run(["hook","codex","PreToolUse"],0,input);
  const status=run(["status",...alice]);
  assert.ok(status.generation);
  const reader=run(["event","--host","hermes","--session","h1","SessionStart"]);
  assert.match(reader.guidance,/codex active writer \(here\)\. hermes active reader \(here\)\./);
  const denied=run(["hook","codex","PreToolUse"],0,{...input,session_id:"c2"});
  assert.equal(denied.hookSpecificOutput.permissionDecision,"deny");
});

test("killing the owning CLI cannot publish a pass through its surviving coordinator",async t=>{
  const {cwd,home,run}=fixture(t,"time.sleep(1)");
  run(["trust","python"]);
  const owner=execFile(cli,["check","python"],{cwd,env:{...process.env,UMBRA_HOME:home}});
  const latest=()=>run(["status"]).jobs[0];
  for(let i=0;i<20&&!latest();i++) await new Promise(r=>setTimeout(r,30));
  const initial=latest();
  assert.equal(initial.state,"running");
  assert.ok(owner.kill("SIGKILL"));
  for(let i=0;i<40&&latest().state==="running";i++) await new Promise(r=>setTimeout(r,60));
  const final=latest();
  assert.equal(final.id,initial.id);
  assert.equal(final.code,2);
  assert.equal(final.state,"abandoned");
});

test("a disconnected follower cannot cancel an in-flight check",async t=>{
  const {cwd,home,run,asyncRun}=fixture(t,"time.sleep(1)");
  run(["trust","python"]);
  const owner=asyncRun(["check","python","--host","codex"]);
  for(let i=0;i<20&&!run(["status"]).jobs.length;i++) await new Promise(r=>setTimeout(r,30));
  const job=run(["status"]).jobs[0];
  assert.equal(job.state,"running");
  const observer=asyncRun(["check","python","--host","hermes"]);
  const follower=execFile(cli,["check","python","--host","antigravity"],{cwd,env:{...process.env,UMBRA_HOME:home}});
  await new Promise(r=>setTimeout(r,350));
  assert.ok(follower.kill("SIGTERM"));
  const [ran,shared]=await Promise.all([owner,observer]);
  assert.deepEqual([ran.rc,ran.source,ran.id],[0,"executed",job.id]);
  assert.deepEqual([shared.rc,shared.source,shared.id],[0,"observed",job.id]);
  assert.equal(run(["status"]).jobs.length,1);
});

test("an exclusive SQLite lock yields unavailable instead of an empty status, claim or pass",async t=>{
  const {run,home}=fixture(t);
  run(["trust","python"]);
  const locker=execFile(PYTHON,["-ISB","-c",
    "import sqlite3,sys; db=sqlite3.connect(sys.argv[1]); db.execute('begin exclusive'); print('locked',flush=True); sys.stdin.readline(); db.rollback()",
    join(home,"live/state.sqlite")],{timeout:12000});
  const closed=new Promise(resolve=>locker.once("close",resolve));
  try{
    const ready=await Promise.race([new Promise(resolve=>locker.stdout.once("data",resolve)),closed]);
    assert.equal(String(ready).trim(),"locked");
    for(const args of [["status"],["claim",...alice,"calc.py"],["check","python"]]){
      assert.ok(run(args,2).unavailable);
    }
  }finally{
    locker.stdin.end();
    await closed;
  }
  const recovered=run(["status"]);
  assert.deepEqual(recovered.activity,[]);
  assert.deepEqual(recovered.jobs,[]);
  assert.equal(run(["check","python"]).source,"executed");
});

test("rank and compare code without returning source or history",t=>{
  const {write,git,run,cwd}=fixture(t);
  write("invoice.js","// SECRET_MARKER\nfunction invoiceInlinePreview() {}");
  write("quote.js","function quoteInlinePreview() {}");
  write("misc.js","// invoiceInlinePreview()\nconst x='invoiceInlinePreview';");
  write("secret.js","function invoiceInlinePreview() {}");
  write("oversize.js"," ".repeat(530000));
  symlinkSync(join(cwd,"secret.js"),join(cwd,"link.js"));
  git("add",".");
  const find=(...args)=>run(["search","--json",...args]);
  assert.ok(Array.isArray(find("--","--all").matches));
  const result=find("where is invoice inline preview");
  assert.deepEqual(result.matches.map(r=>r.path),["invoice.js","quote.js"]);
  assert.equal(result.matches[0].line,2);
  assert.ok(result.partial);
  assert.doesNotMatch(JSON.stringify(result),/SECRET_MARKER/);
  assert.equal(find("--similar","invoiceInlinePreview").matches[0].path,"quote.js");
  assert.equal(find("inline preview","--limit","1").truncated,true);
  assert.equal(find("inline preview","--path","quote").matches.length,1);
});
test("session hints survive host changes, exclude raw prompts and expire on branch or revision changes",t=>{
  const {cwd,run,git,write,home}=fixture(t);
  const input={session_id:"c1",cwd,prompt:"fix double CONFIDENTIAL"};
  const answer=run(["hook","codex","UserPromptSubmit"],0,input);
  assert.match(answer.hookSpecificOutput.additionalContext,/calc.py:1/);
  assert.ok(run(["status"]).checkpoint.candidates.includes("calc.py:1"));
  run(["event",...alice,"PostToolUse","--context"],0,{paths:["calc.py","secret.py","../escape.py"]});
  const a={conversationId:"a1",workspacePaths:[cwd]};
  const msg=run(["hook","antigravity","SessionStart"],0,a).injectSteps.at(-1).systemMessage.systemMessage;
  assert.match(msg,/Prior task host=codex goal=debug/);
  const other=run(["event","--host","hermes","--session","h1","SessionStart"]);
  assert.deepEqual(other.checkpoint.files,["calc.py"]);
  assert.doesNotMatch(readFileSync(join(home,"live/state.sqlite")).toString(),/CONFIDENTIAL|secret.py|escape.py/);
  git("switch","-qc","other");
  assert.equal(run(["status"]).checkpoint,null);
  git("switch","-q","main");
  write("calc.py","pass");git("commit","-qam","changed");
  assert.equal(run(["status"]).checkpoint,null);
  run(["mode","off"]);
  assert.equal(run(["event",...alice,"UserPromptSubmit","--context"],0,{prompt:"fix double"}).guidance,"");
});

test("historical failure locations and task hints expire together and never confer authority",t=>{
  const {run,home,git}=fixture(t,"self.fail('DO_NOT_STORE')");
  run(["event",...bob,"SessionStart","--context"],0,{prompt:"find double"});
  run(["trust","python"]);
  run(["check","python"],1);
  const evidence=()=>run(["search","--evidence","--json"]).matches;
  assert.equal(evidence().length,1);
  const state=join(home,"live/state.sqlite");
  assert.doesNotMatch(readFileSync(state).toString(),/DO_NOT_STORE/);
  git("switch","-qc","alternate");
  assert.equal(evidence().length,0);
  git("switch","-q","main");
  execFileSync(PYTHON,["-ISB","-c",
    "import sqlite3,sys; db=sqlite3.connect(sys.argv[1]); db.executescript('update jobs set seen=1; update tasks set seen=1;')",state]);
  assert.equal(evidence().length,0);
  assert.equal(run(["status"]).checkpoint,null);
  run(["sweep","--apply"]);
  execFileSync(PYTHON,["-ISB","-c",
    "import sqlite3,sys; db=sqlite3.connect(sys.argv[1]); assert not db.execute('select * from failures').fetchall()",state]);
  run(["mode","advisory"]);
  run(["check","python"],2);
});

test("read-only searches never initialize a coordination database",t=>{
  const {cwd,dir}=fixture(t);
  const memory=join(dir,"unused");
  for(const args of [["double"],["--similar","double"],["--evidence"]]){
    const out=execFileSync(cli,["search","--json",...args],{cwd,env:{...process.env,UMBRA_HOME:memory}});
    assert.equal(JSON.parse(out).matches.length>0,args[0]!=="--evidence");
    assert.throws(()=>readFileSync(join(memory,"live/state.sqlite")),{code:"ENOENT"});
  }
});

// Only disposable fixtures emit these observations. Never record CLI payloads.
function trace(t, name, steps) {
  if (process.env.UMBRA_MODEL_TRACE === "1")
    t.diagnostic("UMBRA_TRACE " + JSON.stringify({name, steps}));
}

test("model writer rejects an old guard after reacquisition", t => {
  const {run,write,git}=fixture(t);
  const claim=()=>run(["claim",...alice,"calc.py"]).generation;
  const first=claim();
  run(["release",...alice,"--generation",String(first)]);
  const released=!run(["status"]).activity.some(a=>a.writer);
  assert.ok(released);
  const next=claim();
  write("calc.py","def double(n): return n+n\n");
  git("add","calc.py");
  const guard=n=>["guard",...alice,"--generation",String(n)];
  run(guard(first),2);
  run(["guard",...bob,"--generation",String(next)],2);
  const review=run(guard(next)).review;
  assert.ok(run([...guard(next),"--expect",review]).matched);
  trace(t,"Writer",[
    {state:{phase:"Free"}},
    {action:"Claim",state:{generation:first}},
    {action:"Release",state:{phase:released ? "Free" : "Held"}},
    {action:"Claim",state:{generation:next}},
    {action:"Edit",state:{dirty:!!git("diff","--cached","--name-only")}},
    {action:"Guard",state:{accepted:next}},
  ]);
});

test("model checks reject publication after revocation", async t => {
  const {run,asyncRun}=fixture(t);
  run(["trust","python"]);
  const worker=asyncRun(["check","python"]);
  const running=await waitForJob(run);
  run(["mode","managed"]); // Reset the disposable profile while the child is running.
  const approved=!!run(["status"]).profiles.python;
  const result=await worker;
  assert.equal(result.rc,2);
  assert.equal(approved,false);
  const final=run(["status"]).jobs[0];
  assert.equal(final.state,"abandoned");
  assert.equal(final.id,running.id);
  trace(t,"Checks",[
    {state:{phase:"Idle"}},
    {action:"Start",state:{phase:"Running",job:running.id}},
    {action:"Revoke",state:{approved}},
    {action:"Abandon",state:{phase:"Abandoned",published:0}},
  ]);
});

async function waitForJob(run) {
  for (let i=0;i<20;i++) {
    const job=run(["status"]).jobs.find(j=>j.state==="running");
    if(job) return job;
    await new Promise(resolve=>setTimeout(resolve,20));
  }
  assert.fail("Timed out waiting for a running synthetic check");
}

test("three-agent release demo", async t => {
  const {cwd,run,asyncRun,git,write}=fixture(t);
  run(["hook","codex","UserPromptSubmit"],0,{session_id:"c1",cwd,prompt:"fix double"});
  const owner=run(["claim",...alice,"calc.py"]);
  run(["claim",...bob,"calc.py"],2);
  assert.ok(run(["event","--host","hermes","--session","h1","SessionStart"]).checkpoint.candidates.includes("calc.py:1"));
  t.diagnostic("Codex owns calc.py. Antigravity waits. Hermes sees calc.py:1.");
  run(["release",...alice,"--generation",String(owner.generation)]);
  run(["trust","python"]);
  const jobs=await Promise.all(["codex","antigravity","hermes"].map(h=>asyncRun(["check","python","--host",h])));
  assert.equal(new Set(jobs.map(j=>j.id)).size,1);
  assert.equal(jobs.filter(j=>j.source==="executed").length,1);
  assert.equal(jobs.filter(j=>j.source==="observed").length,2);
  assert.ok(jobs.every(j=>j.rc===0 && j.tests===1));
  t.diagnostic("One approved run, two observers, one passing test.");
  write("calc.py","def double(n): return n+n\n");
  git("commit","-qam","changed");
  run(["check","python"],2);
  assert.equal(run(["status"]).checkpoint,null);
  t.diagnostic("Changed code invalidates both the old approval and the task hint.");
});

test("Claude handles native reads, ignores child signals and fences competing edits",t=>{
  const {cwd,run}=fixture(t);
  const call=(event,extra={})=>run(["hook","claude",event],0,{cwd,session_id:"cc",hook_event_name:event,...extra});
  call("SessionStart");
  call("UserPromptSubmit",{prompt:"fix double"});
  const read={tool_name:"Read",tool_input:{file_path:join(cwd,"calc.py")}};
  call("PostToolUse",read);
  const stats=()=>run(["predict","--stats","--json"]).collection.claude;
  const first=stats();
  assert.equal(first.paired,1);
  call("PostToolUse",{...read,agent_id:"child"});
  call("UserPromptSubmit",{prompt:"unrelated",agent_id:"child"});
  assert.deepEqual(stats(),first);
  run(["claim",...alice,"calc.py"]);
  for(const tool_name of ["Edit","Write","NotebookEdit"]){
    const key=tool_name==="NotebookEdit"?"notebook_path":"file_path";
    const out=call("PreToolUse",{tool_name,agent_id:"child",tool_input:{[key]:join(cwd,"calc.py")}});
    assert.equal(out.hookSpecificOutput.permissionDecision,"deny");
  }
  assert.deepEqual(call("PreToolUse",read),{});
});

test("managed multi-repository edits reserve all paths or none",t=>{
  const {run,cwd,dir}=fixture(t);
  const other=join(dir,"second");
  execFileSync("git",["clone","-q",cwd,other]);
  run(["mode","managed"],0,{},other);
  const patch={cwd,session_id:"c1",tool_name:"apply_patch",tool_input:{
    command:"*** Begin Patch\n*** Update File: calc.py\n*** Update File: "+join(other,"calc.py")+"\n*** End Patch"}};
  const pre=["hook","codex","PreToolUse"];
  assert.equal(run(pre,0,{...patch,session_id:""}).hookSpecificOutput.permissionDecision,"deny");
  const locked=run(["claim",...bob,"calc.py"],0,{},other);
  assert.equal(run(pre,0,patch).hookSpecificOutput.permissionDecision,"deny");
  assert.equal(run(["status",...alice]).generation,null);
  run(["release",...bob,"--generation",String(locked.generation)],0,{},other);
  assert.deepEqual(run(pre,0,patch),{});
  for(const repo of [cwd,other])assert.ok(run(["status",...alice],0,{},repo).generation);
});

test("reapproving identical inputs cannot revive an earlier worker", async t => {
  const {run,asyncRun}=fixture(t);
  run(["trust","python"]);
  const worker=asyncRun(["check","python"]);
  const running=await waitForJob(run);
  const follower=asyncRun(["check","python"]);
  await new Promise(resolve=>setTimeout(resolve,160));
  run(["mode","managed"]);
  run(["trust","python"]);
  const fresh=asyncRun(["check","python"]);
  const [result,observed,next]=await Promise.all([worker,follower,fresh]);
  assert.equal(result.rc,2);
  assert.equal(observed.rc,2);
  assert.equal(run(["status"]).jobs.find(j=>j.id===running.id).state,"abandoned");
  assert.notEqual(next.id,running.id);
  assert.equal(next.source,"executed");
  assert.equal(next.state,"passed");
});

test("duplicate separators in a claim still match the staged path",t=>{
  const {run,write,git,cwd}=fixture(t);
  mkdirSync(join(cwd,"nested"));
  const gen=run(["claim",...alice,"nested//new.txt"]).generation;
  write("nested/new.txt","text");
  git("add","nested/new.txt");
  assert.ok(run(["guard",...alice,"--generation",String(gen)]).review);
});
