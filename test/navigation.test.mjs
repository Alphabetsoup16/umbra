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
