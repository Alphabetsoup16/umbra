import { cli, PYTHON } from "./isolated-git.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import {execFile,execFileSync,spawnSync} from "node:child_process";
import {mkdtempSync,realpathSync,mkdirSync,rmSync,writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {fileURLToPath} from "node:url";
const programs={
  node:"import test from 'node:test';import assert from 'node:assert/strict';import fs from 'node:fs';test('edge',async()=>{await new Promise(r=>setTimeout(r,900));assert.equal(process.env.PRIVATE_INPUT,undefined);assert.ok(!fs.existsSync('.local'));});",
  go:'package lab\nimport ("testing";"os";"time")\nfunc TestEdge(t *testing.T){time.Sleep(900*time.Millisecond);if os.Getenv("PRIVATE_INPUT")!="" {t.Fatal()};t.Run("nested",func(t *testing.T){})}\n'
};
function fixture(t,go=programs.go,node=programs.node){
  const root=realpathSync(mkdtempSync(join(process.env.UMBRA_LAB||tmpdir(),"umbra-polyglot-")));
  t.after(()=>rmSync(root,{recursive:true,force:true}));
  const cwd=join(root,"source");
  mkdirSync(cwd);
  const env={...process.env,UMBRA_HOME:join(root,"state"),PRIVATE_INPUT:"excluded"};
  const write=(p,s)=>writeFileSync(join(cwd,p),s);
  const git=(...args)=>execFileSync("/usr/bin/git",args,{cwd});
  function run(args,code=0){
    const r=spawnSync(cli,args,{cwd,env,encoding:"utf8"});
    assert.equal(r.status,code,args.join(" ")+" "+r.stderr+r.stdout);
    return JSON.parse(r.stdout);
  }
  const start=args=>new Promise((resolve,reject)=>execFile(cli,args,{cwd,env},(err,out,stderr)=>{
    try{resolve({...JSON.parse(out),rc:err?.code??0});}catch{reject(Error(out+stderr));}
  }));
  git("init","-q","-b","main");
  write("go.mod","module example.invalid/lab\n\ngo 1.22\n");
  write("lab_test.go",go);
  write("unit.test.mjs",node);
  write("package.json",'{"scripts":{"pretest":"exit 1","test":"exit 1"}}');
  write(".gitignore",".local\nnode_modules/\n");
  write(".local","not a test input");
  const commit=()=>{git("add","--",".");git("-c","user.name=Fixture","-c","user.email=f@example.invalid","commit","-qm","fixture");};
  commit();
  run(["mode","managed"]);
  return {run,start,write,commit,cwd,env};
}

test("Go and Node elect separate owners, share across hosts and preserve per-profile trust",async t=>{
  const {run,start,write,commit}=fixture(t);
  run(["trust","node","unit.test.mjs"]);
  run(["check","go"],2);
  run(["trust","go","."]);
  const jobs=await Promise.all(["go","node"].flatMap(profile=>["codex","antigravity","hermes"].map(host=>start(["check",profile,"--host",host]))));
  for(const profile of ["go","node"]){
    const group=jobs.filter(j=>j.profile===profile);
    assert.equal(group.length,3,JSON.stringify(jobs));
    assert.equal(group.filter(j=>j.source==="executed").length,1);
    assert.equal(new Set(group.map(j=>j.id)).size,1);
    assert.ok(group.every(j=>j.tests===1&&j.rc===0),JSON.stringify(group));
  }
  assert.notEqual(jobs[0].id,jobs[3].id);
  const auto=run(["check"]);
  assert.deepEqual(auto.results.map(r=>r.profile),["go","node"]);
  assert.ok(auto.results.every(r=>r.source==="executed"));
  write("revision.txt","new");
  run(["check","node"],2);
  commit();
  run(["check","go"],2);
  run(["check","node"],2);
  run(["trust","node"]);
  assert.equal(run(["check"]).profile,"node");
  run(["check","go"],2);
});
for(const [state,code,go,node] of [
  ["failed",1,'package lab\nimport "testing"\nfunc TestBad(t *testing.T){t.Fatal("synthetic")}','import test from "node:test";test("bad",()=>{throw Error("synthetic")})'],
  ["skipped",2,'package lab\nimport "testing"\nfunc TestSkip(t *testing.T){t.Skip()}','import test from "node:test";test.skip("skip",()=>{})'],
  ["empty",2,"package lab\n",'console.log("pass 1")']
]){
  test("both language runners reject "+state+" coverage",async t=>{
    const {run,start}=fixture(t,go,node);
    for(const profile of ["go","node"])run(["trust",profile]);
    const pair=await Promise.all(["go","node"].map(p=>start(["check",p])));
    assert.ok(pair.every(r=>r.rc===code&&r.state!=="passed"),JSON.stringify(pair));
    const evidence=run(["search","--evidence","--json"]);
    assert.equal(evidence.matches.length,state==="failed"?2:0);
    assert.doesNotMatch(JSON.stringify(evidence),/synthetic/);
    if(state==="failed"){
      for(const [profile,path,line] of [["node","unit.test.mjs",1],["go","lab_test.go",3]]){
        const filtered=run(["search","--evidence",profile,"--json"]);
        assert.deepEqual(filtered.matches.map(r=>r.locations),[[{path,line}]]);
      }
    }
    if(state==="skipped")assert.ok(pair.every(r=>r.skipped===1));
  });
}
test("reject unsafe targets, external Go replacements and revoked approvals",async t=>{
  const {run,start,write,commit}=fixture(t);
  for(const [name,target] of [["node","../bad.test.mjs"],["node","package.json"],["go","./../other"],["go","example.com/other"]])
    run(["trust",name,target],2);
  write("go.mod","module example.invalid/lab\n\ngo 1.22\nreplace example.invalid/pkg => ../pkg\n");
  commit();
  run(["trust","go"]);
  run(["check","go"],2);
  run(["trust","node"]);
  const owner=start(["check","node"]);
  for(let i=0;i<15&&!run(["status","--json"]).jobs.some(j=>j.state==="running");i++)await new Promise(r=>setTimeout(r,20));
  run(["mode","off"]);
  assert.equal((await owner).rc,2);
  run(["mode","managed"]);
  run(["check"],2);
});

test("schema migration keeps legacy Python grants and history alongside Node",t=>{
  const {cwd,env,run,write,commit}=fixture(t);
  rmSync(join(cwd,".local"));
  write("test_fixture.py","import unittest\nclass T(unittest.TestCase):\n def test_ok(self): pass\n");
  commit();
  run(["trust","python"]);
  run(["check","python"]);
  const db=join(env.UMBRA_HOME,"live/state.sqlite");
  const migrateBack=[
    "import sqlite3,json,sys","db=sqlite3.connect(sys.argv[1])",
    "key=json.loads(db.execute('select trusted from config').fetchone()[0])['python']['key']",
    "db.execute('update config set trusted=?',(key,))","db.execute('alter table jobs drop column profile')",
    "db.execute('pragma user_version=1')","db.commit()"
  ].join("\n");
  execFileSync(PYTHON,["-ISB","-c",migrateBack,db]);
  assert.equal(run(["doctor"]).schema,2);
  assert.equal(run(["status","--json"]).jobs[0].profile,"python");
  run(["trust","node"]);
  assert.equal(run(["check","python"]).state,"passed");
  assert.deepEqual(Object.keys(run(["status","--json"]).profiles).sort(),["node","python"]);
});

test("working changes invalidate shared Go and Node evidence",async t=>{
  const {run,start,write}=fixture(t);
  run(["trust","node"]);
  run(["trust","go"]);
  const jobs=["go","node"].map(name=>start(["check",name]));
  for(let i=0;i<15&&run(["status","--json"]).jobs.length<2;i++)await new Promise(r=>setTimeout(r,20));
  write("revision.txt","human change");
  assert.ok((await Promise.all(jobs)).every(j=>j.rc===2));
  const status=run(["status","--json"]);
  assert.equal(status.jobs.length,2);
  assert.ok(status.jobs.every(job=>job.state==="invalid"));
});

test("scoped carryover runs only identical inputs and never imports a later commit's extra files",t=>{
  const {run,write,commit,cwd}=fixture(t,programs.go,
    "import test from 'node:test';import fs from 'node:fs';import assert from 'node:assert/strict';test('isolation',()=>{assert.equal(fs.existsSync('outside.test.mjs'),false)})");
  mkdirSync(join(cwd,"fixtures"));
  write("fixtures/input.txt","original");
  commit();
  run(["trust","go",".","--include","lab_test.go"]);
  run(["trust","node","unit.test.mjs","--include","unit.test.mjs","--include","fixtures"]);
  write("outside.test.mjs","throw Error('not approved')");
  commit();
  const results=run(["check"]).results;
  assert.deepEqual(results.map(r=>[r.profile,r.tests,r.source]),[["go",1,"executed"],["node",1,"executed"]]);
  write("fixtures/new.txt","new asset");
  commit();
  run(["check","node"],2);
  run(["check"],2);
  const profiles=run(["status","--json"]).profiles;
  assert.equal(profiles.go.current,true);
  assert.equal(profiles.node.current,false);
  write("go.sum","new lock");
  commit();
  run(["check","go"],2);
});

test("carryover rejects pathspecs, omitted targets, missing files and changed tests",t=>{
  const {run,write,commit}=fixture(t);
  for(const path of ["../escape","*","./","missing","go.mod"]){
    run(["trust","node","unit.test.mjs","--include",path],2);
  }
  run(["trust","node","unit.test.mjs","--include","unit.test.mjs"]);
  write("unit.test.mjs","throw Error('changed test must not execute')");
  commit();
  run(["check","node"],2);
  assert.deepEqual(run(["status","--json"]).jobs,[]);
});

test("optional resources require explicit matching approvals and verified offline inputs", t=>{
  const {run,write,commit}=fixture(t);
  run(["trust","node","unit.test.mjs"]);
  run(["trust","node","unit.test.mjs","--npm","missing"],2);
  write("package-lock.json",JSON.stringify({lockfileVersion:3,packages:{"node_modules/demo":{
    version:"1.0.0",resolved:"https://registry.npmjs.org/demo/-/demo-1.0.0.tgz",
    integrity:"sha512-"+Buffer.alloc(64).toString("base64")}}}));
  commit();
  run(["trust","node","unit.test.mjs","--npm","demo"],2);
  assert.equal(run(["status","--json"]).profiles.node.current,false);
  run(["check","node"],2);
  const tests=fileURLToPath(new URL("./test_resources.py",import.meta.url));
  execFileSync(PYTHON,["-ISB",tests]);
});

const predictions=fileURLToPath(new URL("./test_predict.py",import.meta.url));
test("reference models · prediction, research and recovery",()=>{
  execFileSync(PYTHON,["-ISB",predictions]);
  execFileSync(PYTHON,["-ISB",fileURLToPath(new URL("./test_retrieval.py",import.meta.url))]);
});
test("native CLI · prediction hooks, isolation and permissions",()=>{
  execFileSync(PYTHON,["-ISB",fileURLToPath(new URL("./test_hooks.py",import.meta.url))]);
});

test("explicit Go targets must each execute tests, while wildcard scans allow helpers", t => {
  const {run, write, commit, cwd} = fixture(t, 'package lab\nimport "testing"\nfunc TestOK(t *testing.T) {}');
  mkdirSync(join(cwd, "helper"));
  write("helper/helper.go", "package helper\n");
  commit();
  run(["trust","go",".","./helper"]);
  const result = run(["check","go"],2);
  assert.equal(result.state,"invalid");
  assert.equal(result.tests,1);
  run(["trust","go","./..."]);
  assert.equal(run(["check","go"]).tests,1);
});

test("Node approvals reject tracked node_modules in selected inputs",t=>{
  const {run,write,commit,cwd}=fixture(t);
  write(".gitignore",".local\n");
  mkdirSync(join(cwd,"fixtures/node_modules/demo"),{recursive:true});
  write("fixtures/node_modules/demo/index.js","export default 1;");
  commit();
  run(["trust","node","unit.test.mjs"],2);
  run(["trust","node","unit.test.mjs","--include","unit.test.mjs","--include","fixtures"],2);
  run(["trust","node","unit.test.mjs","--include","unit.test.mjs"]);
  assert.equal(run(["check","node"]).state,"passed");
});
