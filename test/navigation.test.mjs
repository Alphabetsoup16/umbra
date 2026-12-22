import { cli } from "./isolated-git.mjs";
import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, renameSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

test("map and symbol use visible tracked working files without following links", t => {
  const cwd = mkdtempSync(join(tmpdir(), "umbra-nav-"));
  t.after(() => rmSync(cwd, {recursive:true, force:true}));
  const run = (...args) => JSON.parse(execFileSync(cli, [...args, "--json"],
    {cwd, encoding:"utf8", stdio:["ignore","pipe","pipe"]}));
  const put = (path, text) => writeFileSync(join(cwd, path), text);
  execFileSync("git", ["init","-q"], {cwd});
  mkdirSync(join(cwd,"lib"));
  put("lib/f.cpp", "void probe(int x) {}\n");
  put("use.cpp", '// probe()\n"probe()"\nprobe2();\nprobe(1);\n');
  for (const path of [".hide.py","secrets.py","credentials.py"]) put(path,"probe()");
  symlinkSync("use.cpp", join(cwd,"link.cpp"));
  execFileSync("git", ["add","."], {cwd});
  put("extra.cpp","probe();");
  assert.deepEqual(run("map").paths, ["lib/f.cpp","use.cpp"]);
  const map = filter => execFileSync(cli,["map","--limit","1",...filter],{cwd,encoding:"utf8"});
  assert.match(map([]),/2 eligible files[\s\S]*Sample only/);
  assert.doesNotMatch(map([]),/secrets|credentials|link.cpp|extra.cpp/);
  assert.match(map(["--path","missing"]),/No matching tracked files/);
  assert.deepEqual(run("map","--path","LIB").paths, ["lib/f.cpp"]);
  assert.deepEqual(run("symbol","probe").matches, [
    {kind:"definition",path:"lib/f.cpp",line:1}, {kind:"call",path:"use.cpp",line:4}]);
  assert.equal(run("symbol","probe","--limit","1").truncated,true);
  assert.throws(() => run("symbol",".*"));
  assert.throws(() => run("map","--path","../"));
  put("use.cpp","other();");
  assert.deepEqual(run("symbol","probe").counts,{definition:1});
  renameSync(join(cwd,"lib"),join(cwd,"moved"));
  symlinkSync("moved",join(cwd,"lib"));
  assert.deepEqual(run("symbol","probe").matches,[]);
  assert.equal(run("symbol","probe").partial,true);
});

test("Rust lifetimes preserve real symbols while literals stay masked", t => {
  const cwd = mkdtempSync(join(tmpdir(), "umbra-rust-nav-"));
  t.after(() => rmSync(cwd, {recursive:true, force:true}));
  execFileSync("git", ["init","-q"], {cwd});
  writeFileSync(join(cwd,"lib.rs"), [
    "fn borrow<'a>(arg: &'a str) -> &'a str { probe(arg); arg } // 'a",
    "fn other<'a>(x: &'a str) { let c = 'p'; let s = \"probe(x)\"; }",
    "/* probe() */ probe(x);"
  ].join("\n"));
  execFileSync("git", ["add","lib.rs"], {cwd});
  const run = (...args) => JSON.parse(execFileSync(cli, [...args, "--json"], {cwd, encoding:"utf8"}));
  assert.deepEqual(run("symbol","probe").matches.map(m=>m.line), [1,3]);
  assert.deepEqual(run("symbol","p").matches, []);
  assert.equal(run("search","probe").matches[0].line, 1);
});

test("one symbol scan preserves per-name results, scope and gaps", t => {
  const cwd = mkdtempSync(join(tmpdir(), "umbra-symbols-"));
  t.after(() => rmSync(cwd, {recursive:true, force:true}));
  const run = (...args) => JSON.parse(execFileSync(cli, ["symbol", ...args, "--json"],
    {cwd, encoding:"utf8", stdio:["ignore","pipe","pipe"]}));
  execFileSync("git", ["init","-q"], {cwd});
  writeFileSync(join(cwd,"entry.py"), [
    "def sum_up():", "    return sum(sum_up()) + sum(1)",
    "# absent()", "label = 'absent()'", "Sum()", "sum_up_extra()"
  ].join("\n"));
  writeFileSync(join(cwd,"other.py"), "absent()");
  execFileSync("git", ["add","."], {cwd});
  const names = ["sum","sum_up","absent","Sum","sum_up_extra","a","b","c"];
  const flags = ["--limit","1","--path","entry"];
  const result = run(...names,...flags);
  assert.equal(result.scanned,1);
  assert.equal(result.symbols.sum.truncated,true);
  assert.deepEqual(result.symbols.absent.matches,[]);
  for (const name of names) {
    const {matches,counts,truncated,...shared} = run(name,...flags);
    assert.deepEqual(result.symbols[name],{matches,counts,truncated});
    for (const [key,value] of Object.entries(shared)) assert.deepEqual(result[key],value);
  }
  for (const args of [["a","a"],[...names,"d"],["a","."],["a","1b"],["a",""],["a","x".repeat(101)]])
    assert.throws(() => run(...args));
  renameSync(join(cwd,"entry.py"),join(cwd,"moved.py"));
  symlinkSync("moved.py",join(cwd,"entry.py"));
  const partial = run("sum","absent",...flags);
  assert.equal(partial.partial,true);
  assert.equal(partial.skipped,1);
  assert.deepEqual(partial.symbols.sum.matches,[]);
});

test("single-name discovery is isolated to explicit local shadow trials", t => {
  const cwd = mkdtempSync(join(tmpdir(), "umbra-discovery-"));
  t.after(() => rmSync(cwd, {recursive:true, force:true}));
  execFileSync("git", ["init","-q"], {cwd});
  writeFileSync(join(cwd, "entry.py"), "def start(): return target()\n");
  writeFileSync(join(cwd, "lib.py"), "def target(): return 1\n");
  execFileSync("git", ["add","."], {cwd});
  const commit = () => execFileSync("git", ["-c","user.name=Lab","-c","user.email=lab@example.invalid","commit","--allow-empty","-qm","fixture"],{cwd});
  const run = (lab,mode,...options) => JSON.parse(execFileSync(cli, ["symbol","start", ...options],
    {cwd,encoding:"utf8",env:{...process.env,UMBRA_LAB:lab,UMBRA_PREDICT:mode}}));
  assert.ok(!("shadow_evidence" in run("1","test","--json")));
  commit();
  const ordinary = run("1","off","--json");
  assert.ok(!("shadow_evidence" in ordinary));
  assert.deepEqual(run("","test","--json"),ordinary);
  assert.deepEqual(run("1","test"),ordinary);
  const {shadow_evidence,...normal} = run("1","test","--json");
  assert.deepEqual(normal,ordinary);
  assert.deepEqual(shadow_evidence.locations,[{name:"target",path:"lib.py",line:1}]);
  assert.equal(shadow_evidence.version,1);
  const receipt=()=>run("1","test","--json").shadow_evidence.receipt;
  const original=receipt();
  assert.match(original,/^[a-f0-9]{64}$/);
  assert.equal(original,shadow_evidence.receipt);
  writeFileSync(join(cwd,"lib.py"), "def target(): return 2\n");
  assert.notEqual(receipt(),original);
  writeFileSync(join(cwd,"lib.py"), "def target(): return 1\n");
  assert.equal(receipt(),original);
  execFileSync("git", ["checkout","-qb","other"], {cwd});
  const branch=receipt();
  assert.notEqual(branch,original);
  commit();
  assert.notEqual(receipt(),branch);
  assert.ok(!("shadow_evidence" in run("1","test","target","--json")));
  assert.ok(!("shadow_evidence" in run("1","test","--path","entry","--json")));
  renameSync(join(cwd,"lib.py"),join(cwd,"moved.py"));
  symlinkSync("moved.py",join(cwd,"lib.py"));
  assert.deepEqual(run("1","test","--json"),run("1","off","--json"));
});
