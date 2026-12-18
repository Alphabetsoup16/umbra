import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import {cli} from "./isolated-git.mjs";
import {spawnSync} from "node:child_process";
import {realpathSync} from "node:fs";
function readLessons(home,query="",limit=10) {
  const run=spawnSync(cli,["lessons","--personal","--json","--limit",String(limit),...(query?[query]:[])],
    {env:{...process.env,UMBRA_HOME:realpathSync(home)}, encoding:"utf8"});
  if(run.status!==0) throw Error(run.stderr);
  return JSON.parse(run.stdout);
}

test("lessons isolate scopes, filter, expire and enforce permissions", t => {
  const home = mkdtempSync(join(tmpdir(), "umbra-lessons-"));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  mkdirSync(join(home, "lessons"));
  const hash = createHash("sha256").update("hermes-personal").digest("hex").slice(0,16);
  const file = join(home, "lessons", hash + ".json");
  const now = Math.floor(Date.now()/1000);
  writeFileSync(file, JSON.stringify([{saved:now, text:"Retry"}, {saved:now, text:"Other"},
    {saved:now-90*86400, text:"Retry old"}]), {mode:0o600});
  assert.deepEqual(readLessons(home,"retry"), [{saved:now,text:"Retry"}]);
  assert.equal(readLessons(home).length,2);
  assert.equal(readLessons(home,"",1).length,1);
  chmodSync(file,0o644);
  assert.throws(() => readLessons(home));
});

test("lesson reads reject redirected directories and hide invalid stored content", t => {
  const home = mkdtempSync(join(tmpdir(), "umbra-lessons-"));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  const dir = join(home, "other");
  mkdirSync(dir);
  const file = join(dir, createHash("sha256").update("hermes-personal").digest("hex").slice(0,16) + ".json");
  writeFileSync(file, "private fixture", {mode:0o600});
  symlinkSync(dir, join(home, "lessons"));
  assert.throws(() => readLessons(home));
  rmSync(join(home, "lessons"));
  mkdirSync(join(home, "lessons"));
  const path = file.replace("/other/", "/lessons/");
  writeFileSync(path, "private fixture", {mode:0o600});
  assert.throws(() => readLessons(home));
  writeFileSync(path, "[null]");
  assert.throws(() => readLessons(home));
});
