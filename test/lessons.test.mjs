import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { chmodSync, mkdirSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { readLessons } from "../src/lessons.mjs";

test("lessons isolate scopes, filter, expire and enforce permissions", t => {
  const home = mkdtempSync(join(tmpdir(), "umbra-lessons-"));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  mkdirSync(join(home, "lessons"));
  const hash = createHash("sha256").update("one").digest("hex").slice(0,16);
  const file = join(home, "lessons", hash + ".json");
  const now = 10000000;
  writeFileSync(file, JSON.stringify([{saved:now, text:"Retry"}, {saved:now, text:"Other"},
    {saved:now-90*86400, text:"Retry old"}]), {mode:0o600});
  assert.deepEqual(readLessons(home,"one","retry",10,now*1000), [{saved:now,text:"Retry"}]);
  assert.deepEqual(readLessons(home,"two"), []);
  assert.equal(readLessons(home,"one","",1,now*1000).length,1);
  chmodSync(file,0o644);
  assert.throws(() => readLessons(home,"one"), /Unsafe/);
});

test("lesson reads reject redirected directories and hide invalid stored content", t => {
  const home = mkdtempSync(join(tmpdir(), "umbra-lessons-"));
  t.after(() => rmSync(home, {recursive:true, force:true}));
  const dir = join(home, "other");
  mkdirSync(dir);
  const file = join(dir, createHash("sha256").update("one").digest("hex").slice(0,16) + ".json");
  writeFileSync(file, "private fixture", {mode:0o600});
  symlinkSync(dir, join(home, "lessons"));
  assert.throws(() => readLessons(home, "one"), /Unsafe Umbra lesson/);
  rmSync(join(home, "lessons"));
  mkdirSync(join(home, "lessons"));
  const path = file.replace("/other/", "/lessons/");
  writeFileSync(path, "private fixture", {mode:0o600});
  assert.throws(() => readLessons(home, "one"), /^Error: Invalid Umbra lesson file\.$/);
  writeFileSync(path, "[null]");
  assert.throws(() => readLessons(home, "one"), /Invalid Umbra lesson file/);
});
