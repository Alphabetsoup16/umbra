import {copyFileSync,realpathSync} from "node:fs";
import { cli as CLI } from "./isolated-git.mjs";
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";


const GIT_BIN = existsSync("/usr/bin/git") ? "/usr/bin/git" : "git";

function runCli(args, { cwd, env = {}, input } = {}) {
  const res = spawnSync(CLI, args, {
    cwd,
    input,
    encoding: "utf8",
    env: { ...process.env, ...env },
  });
  return res;
}

function git(args, cwd) {
  const res = spawnSync(GIT_BIN, args, { cwd, encoding: "utf8" });
  if (res.status !== 0) {
    throw new Error(`git ${args.join(" ")} failed: ${res.stderr}`);
  }
  return res.stdout.trim();
}

function setupTestEnv() {
  const base = realpathSync(mkdtempSync(path.join(os.tmpdir(), "umbra-test-")));
  const repo = path.join(base, "repo");
  const memHome = path.join(base, "mem");
  mkdirSync(repo, { recursive: true });
  mkdirSync(memHome, { recursive: true });

  git(["init"], repo);
  git(["config", "user.name", "Test User"], repo);
  git(["config", "user.email", "test@example.com"], repo);
  writeFileSync(path.join(repo, ".gitignore"), ".env\n");
  writeFileSync(path.join(repo, "app.js"), "console.log('v0');\n");
  writeFileSync(path.join(repo, ".env"), "API_KEY=supersecretvalue123\n");
  git(["add", ".gitignore", "app.js"], repo);
  git(["commit", "-m", "initial commit"], repo);

  const txPath = path.join(base, "transcript.jsonl");
  writeFileSync(
    txPath,
    [
      JSON.stringify({ step_index: 0, type: "USER_INPUT", content: "Change greeting to v1" }),
      JSON.stringify({ step_index: 1, type: "PLANNER_RESPONSE", content: "Updating app.js", tool_calls: [{ name: "edit_file" }] }),
      JSON.stringify({ step_index: 2, type: "USER_INPUT", content: "Add helper.js" }),
    ].join("\n") + "\n",
  );

  const env = { UMBRA_HOME: memHome };
  return { base, repo, memHome, txPath, env };
}

test("Antigravity & Codex lifecycles, secret scrubbing, queries, diff-turn, rewind, and fork", () => {
  const { base, repo, memHome, txPath, env } = setupTestEnv();
  try {
    const headBefore = git(["rev-parse", "HEAD"], repo);

    // 1. Antigravity SessionStart -> baseline turn-0
    let res = runCli(["hook", "antigravity", "SessionStart"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        conversationId: "conv-agy-1",
        cwd: repo,
        transcriptPath: txPath,
        lastUserInput: "Fix bug with token ghp_1234567890abcdef1234",
      }),
    });
    assert.equal(res.status, 0);
    assert.match(JSON.parse(res.stdout).injectSteps[0].systemMessage.systemMessage, /Mode advisory.*antigravity active/);

    // 2. Modify app.js & .env; PostToolUse for both (.env must be skipped, secret scrubbed)
    writeFileSync(path.join(repo, "app.js"), "console.log('v1');\n");
    res = runCli(["hook", "antigravity", "PostToolUse"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        conversationId: "conv-agy-1",
        cwd: repo,
        stepIdx: 1,
        transcriptPath: txPath,
        lastUserInput: "Update greeting using Bearer abcdef1234567890abcdef",
        toolCall: { name: "edit_file", args: { TargetFile: path.join(repo, "app.js") } },
      }),
    });
    assert.equal(res.status, 0);
    assert.equal(res.stdout.trim(), "{}");

    res = runCli(["hook", "antigravity", "PostToolUse"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        conversationId: "conv-agy-1",
        cwd: repo,
        stepIdx: 2,
        transcriptPath: txPath,
        lastUserInput: "Update env",
        toolCall: { name: "write_file", args: { TargetFile: path.join(repo, ".env") } },
      }),
    });
    assert.equal(res.status, 0);
    assert.equal(res.stdout.trim(), "{}");

    // Stop -> creates turn-1 and drains spool
    res = runCli(["hook", "antigravity", "Stop"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        conversationId: "conv-agy-1",
        cwd: repo,
        transcriptPath: txPath,
        lastUserInput: "Update greeting using Bearer abcdef1234567890abcdef",
      }),
    });
    assert.equal(res.status, 0);
    assert.deepEqual(JSON.parse(res.stdout), { decision: "stop" });

    // 3. Stop again with no changes -> deduplicated (no turn-2 created)
    res = runCli(["hook", "antigravity", "Stop"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        conversationId: "conv-agy-1",
        cwd: repo,
        transcriptPath: txPath,
        lastUserInput: "No-op turn",
      }),
    });
    assert.equal(res.status, 0);

    // 4. Codex SessionStart -> UserPromptSubmit -> PostToolUse (apply_patch) + shell file edit -> Stop
    res = runCli(["hook", "codex", "SessionStart"], {
      cwd: repo,
      env,
      input: JSON.stringify({ session_id: "sess-codex-1", cwd: repo, transcript_path: txPath }),
    });
    assert.equal(res.status, 0);
    assert.match(JSON.parse(res.stdout).hookSpecificOutput.additionalContext, /Mode advisory.*codex active/);

    res = runCli(["hook", "codex", "UserPromptSubmit"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        session_id: "sess-codex-1",
        cwd: repo,
        prompt: "Add helper and patch app with key rnd_secret1234567890",
      }),
    });
    assert.equal(res.status, 0);

    writeFileSync(path.join(repo, "app.js"), "console.log('v2');\n");
    writeFileSync(path.join(repo, "shell-created.txt"), "created by bash\n");

    res = runCli(["hook", "codex", "PostToolUse"], {
      cwd: repo,
      env,
      input: JSON.stringify({
        session_id: "sess-codex-1",
        cwd: repo,
        transcript_path: txPath,
        tool_name: "apply_patch",
        tool_input: { patch: "*** Begin Patch\n*** Update File: app.js\n@@\n*** End Patch" },
      }),
    });
    assert.equal(res.status, 0);

    res = runCli(["hook", "codex", "Stop"], {
      cwd: repo,
      env,
      input: JSON.stringify({ session_id: "sess-codex-1", cwd: repo, transcript_path: txPath }),
    });
    assert.equal(res.status, 0);
    assert.equal(res.stdout.trim(), "{}");

    // 5. Verify queries: why, search, checkpoints, stats, transcript
    const whyApp = JSON.parse(runCli(["why", "app.js", "--json"], { cwd: repo, env }).stdout);
    assert.equal(whyApp.length, 2);
    assert.ok(whyApp.some((r) => r.harness === "codex" && r.prompt_excerpt.includes("[REDACTED]") && !r.prompt_excerpt.includes("rnd_secret")));
    assert.ok(whyApp.some((r) => r.harness === "antigravity" && r.prompt_excerpt.includes("Bearer [REDACTED]")));

    const whyShell = JSON.parse(runCli(["why", "shell-created.txt", "--json"], { cwd: repo, env }).stdout);
    assert.equal(whyShell.length, 1);
    assert.equal(whyShell[0].tool_name, "turn_diff");

    const whyEnv = JSON.parse(runCli(["why", ".env", "--json"], { cwd: repo, env }).stdout);
    assert.equal(whyEnv.length, 0, ".env must never be recorded");

    const searchRes = JSON.parse(runCli(["search", "--history", "helper", "--json"], { cwd: repo, env }).stdout);
    assert.ok(searchRes.length >= 1);

    const cps = JSON.parse(runCli(["checkpoints", "--json"], { cwd: repo, env }).stdout);
    // Antigravity turn-0, turn-1; Codex turn-0 (baseline at v1), turn-1 (v2 + shell-created.txt)
    assert.equal(cps.length, 4);

    const agyTurn1 = cps.find((c) => c.harness === "antigravity" && c.turn_num === 1);
    const agyTurn0 = cps.find((c) => c.harness === "antigravity" && c.turn_num === 0);
    assert.ok(agyTurn1 && agyTurn0);
    assert.match(agyTurn1.git_ref, /^refs\/umbra\/checkpoint\/[0-9a-f-]{36}$/);

    // 6. Verify transcript slice
    const txOut = runCli(["transcript", txPath, "--step", "1", "--context", "1"], { cwd: repo, env });
    assert.equal(txOut.status, 0);
    assert.match(txOut.stdout, /\[step 1\]/);

    // 7. Verify diff-turn
    const diffOut = runCli(["diff-turn", agyTurn0.id, agyTurn1.id], { cwd: repo, env });
    assert.equal(diffOut.status, 0);
    assert.match(diffOut.stdout, /\+console\.log\('v1'\);/);

    // 8. Verify rewind dry-run and --apply
    const dryRewind = runCli(["rewind", agyTurn1.id], { cwd: repo, env });
    assert.equal(dryRewind.status, 0);
    assert.match(dryRewind.stdout, /Dry run/);
    assert.equal(readFileSync(path.join(repo, "app.js"), "utf8"), "console.log('v2');\n");

    const applyRewind = runCli(["rewind", agyTurn1.id, "--apply"], { cwd: repo, env });
    assert.equal(applyRewind.status, 0);
    assert.equal(readFileSync(path.join(repo, "app.js"), "utf8"), "console.log('v1');\n");
    assert.equal(existsSync(path.join(repo, "shell-created.txt")), false, "added file after target turn should be removed");
    assert.equal(readFileSync(path.join(repo, ".env"), "utf8"), "API_KEY=supersecretvalue123\n", "ignored .env must be untouched");
    assert.equal(git(["rev-parse", "HEAD"], repo), headBefore, "HEAD must not move on rewind");

    // 9. Verify fork creates a detached worktree at turn-0 (v0)
    const forkDir = path.join(base, "fork-v0");
    const forkRes = runCli(["fork", agyTurn0.id, forkDir], { cwd: repo, env });
    assert.equal(forkRes.status, 0);
    assert.equal(readFileSync(path.join(forkDir, "app.js"), "utf8"), "console.log('v0');\n");

    // 10. Verify stats
    const stats = JSON.parse(runCli(["stats", "--json"], { cwd: repo, env }).stdout);
    assert.equal(stats.provenanceCount, 3);
    assert.equal(stats.checkpointCount, 4);
    assert.equal(stats.spoolPending, 0);

    // 11. Verify --flag=value syntax and existing-target fork error
    const whyLimited = JSON.parse(runCli(["why", "app.js", "--limit=1", "--json"], { cwd: repo, env }).stdout);
    assert.equal(whyLimited.length, 1);

    const existingFork = runCli(["fork", agyTurn0.id, forkDir], { cwd: repo, env });
    assert.equal(existingFork.status, 1);
    assert.match(existingFork.stderr, /Target directory already exists/);
    assert.doesNotMatch(existingFork.stderr, /at cmdFork/);
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

test("Help output, flag validation, suggestions, and actionable errors", () => {
  const base = mkdtempSync(path.join(os.tmpdir(), "umbra-cli-test-"));
  const memHome = path.join(base, "mem");
  mkdirSync(memHome, { recursive: true });
  const env = { UMBRA_HOME: memHome };

  try {
    for (const args of [["--help"], ["-h"], ["help"]]) {
      const res = runCli(args, { env });
      assert.equal(res.status, 0);
      assert.match(res.stdout, /Recommended Agent Workflow:/);
      assert.match(res.stdout, /Shadow Git Checkpoints/);
      assert.match(res.stdout, /Exit codes:/);
    }

    for (const args of [["help", "rewind"], ["rewind", "--help"], ["rewind", "-h"]]) {
      const res = runCli(args, { env });
      assert.equal(res.status, 0);
      assert.match(res.stdout, /Usage:\n\s+umbra rewind <ref-or-id>/);
      assert.match(res.stdout, /--apply/);
      assert.match(res.stdout, /Examples:/);
    }

    const ver = runCli(["--version"], { env });
    assert.equal(ver.status, 0);
    assert.match(ver.stdout, /^umbra \d+\.\d+\.\d+/);

    const read = file => readFileSync(new URL("../" + file, import.meta.url), "utf8");
    const { version } = JSON.parse(read("package.json"));
    assert.equal(ver.stdout.trim(), "umbra " + version);
    assert.equal(JSON.parse(read("integrations/antigravity/plugin.json")).version, version);
    assert.ok(read("integrations/hermes/hermes-umbra/plugin.yaml").includes("version: " + version + "\n"));
    const status = runCli(["help", "status"], { env });
    assert.match(status.stdout, /umbra status \[--json\]/);

    const unknownCmd = runCli(["diff"], { env });
    assert.equal(unknownCmd.status, 2);
    assert.match(unknownCmd.stderr, /Unknown command "diff"/);
    assert.match(unknownCmd.stderr, /Did you mean "diff-turn"\?/);

    const unknownFlag = runCli(["why", "app.js", "--bogus"], { env });
    assert.equal(unknownFlag.status, 2);
    assert.match(unknownFlag.stderr, /Unknown flag "--bogus" for command "why"/);
    assert.match(unknownFlag.stderr, /Allowed flags:/);

    const missingWhy = runCli(["why"], { env });
    assert.equal(missingWhy.status, 2);
    assert.match(missingWhy.stderr, /Missing required <file> argument/);
    assert.match(missingWhy.stderr, /Usage: umbra why <file>/);

    const missingFork = runCli(["fork", "abc123"], { env });
    assert.equal(missingFork.status, 2);
    assert.match(missingFork.stderr, /Usage: umbra fork <ref-or-id> <target-dir>/);

    const badLimit = runCli(["checkpoints", "--limit=abc"], { env });
    assert.equal(badLimit.status, 2);
    assert.match(badLimit.stderr, /Invalid integer for --limit: "abc"/);

    const missingCp = runCli(["rewind", "deadbeef"], { cwd: base, env });
    assert.equal(missingCp.status, 1);
    assert.match(missingCp.stderr, /Checkpoint "deadbeef" not found/);
    assert.match(missingCp.stderr, /Hint:.*umbra checkpoints/);

    const missingTx = runCli(["transcript", path.join(base, "missing.jsonl")], { env });
    assert.equal(missingTx.status, 1);
    assert.match(missingTx.stderr, /Transcript file not found/);
    assert.match(missingTx.stderr, /Hint:.*umbra why/);
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

test("No-workspace and multi-repo edits resolve per-repo provenance and checkpoints", () => {
  const base = mkdtempSync(path.join(os.tmpdir(), "umbra-multirepo-test-"));
  const outsideDir = path.join(base, "no-workspace");
  const repoA = path.join(base, "repoA");
  const repoB = path.join(base, "repoB");
  const memHome = path.join(base, "mem");
  mkdirSync(outsideDir, { recursive: true });
  mkdirSync(repoA, { recursive: true });
  mkdirSync(repoB, { recursive: true });
  mkdirSync(memHome, { recursive: true });

  for (const [repo, file] of [
    [repoA, "a.txt"],
    [repoB, "b.txt"],
  ]) {
    git(["init"], repo);
    git(["config", "user.name", "Test User"], repo);
    git(["config", "user.email", "test@example.com"], repo);
    writeFileSync(path.join(repo, file), "initial\n");
    git(["add", file], repo);
    git(["commit", "-m", "init"], repo);
  }

  const env = { UMBRA_HOME: memHome };

  try {
    writeFileSync(path.join(repoA, "a.txt"), "edited A\n");
    writeFileSync(path.join(repoB, "b.txt"), "edited B\n");

    for (const targetFile of [path.join(repoA, "a.txt"), path.join(repoB, "b.txt")]) {
      const res = runCli(["hook", "antigravity", "PostToolUse"], {
        cwd: outsideDir,
        env,
        input: JSON.stringify({
          conversationId: "conv-multi",
          cwd: outsideDir,
          stepIdx: 1,
          lastUserInput: "Edit both repos without an active workspace",
          toolCall: { name: "edit_file", args: { TargetFile: targetFile } },
        }),
      });
      assert.equal(res.status, 0);
    }

    const stop1 = runCli(["hook", "antigravity", "Stop"], {
      cwd: outsideDir,
      env,
      input: JSON.stringify({
        conversationId: "conv-multi",
        cwd: outsideDir,
        lastUserInput: "Edit both repos without an active workspace",
      }),
    });
    assert.equal(stop1.status, 0);

    const whyA = JSON.parse(runCli(["why", "a.txt", "--repo", repoA, "--json"], { cwd: outsideDir, env }).stdout);
    assert.equal(whyA.length, 1);
    assert.equal(whyA[0].file_path, "a.txt");
    assert.equal(whyA[0].repo_name, "repoA");
    assert.equal(whyA[0].tool_name, "edit_file");

    const whyB = JSON.parse(runCli(["why", "b.txt", "--repo", repoB, "--json"], { cwd: outsideDir, env }).stdout);
    assert.equal(whyB.length, 1);
    assert.equal(whyB[0].file_path, "b.txt");
    assert.equal(whyB[0].repo_name, "repoB");
    assert.equal(whyB[0].tool_name, "edit_file");

    const cpsA1 = JSON.parse(runCli(["checkpoints", "--repo", repoA, "--json"], { cwd: outsideDir, env }).stdout);
    const cpsB1 = JSON.parse(runCli(["checkpoints", "--repo", repoB, "--json"], { cwd: outsideDir, env }).stdout);
    assert.equal(cpsA1.length, 1);
    assert.equal(cpsA1[0].turn_num, 0);
    assert.match(cpsA1[0].git_ref, /^refs\/umbra\/checkpoint\/[0-9a-f-]{36}$/);
    assert.equal(cpsB1.length, 1);
    assert.equal(cpsB1[0].turn_num, 0);

    // Edit only repoA in turn 2 -> repoA gets turn-1 while repoB stays at 1 checkpoint
    writeFileSync(path.join(repoA, "a2.txt"), "second file in A\n");
    const post2 = runCli(["hook", "antigravity", "PostToolUse"], {
      cwd: outsideDir,
      env,
      input: JSON.stringify({
        conversationId: "conv-multi",
        cwd: outsideDir,
        stepIdx: 2,
        lastUserInput: "Add a2.txt in repoA",
        toolCall: { name: "write_file", args: { TargetFile: path.join(repoA, "a2.txt") } },
      }),
    });
    assert.equal(post2.status, 0);

    const stop2 = runCli(["hook", "antigravity", "Stop"], {
      cwd: outsideDir,
      env,
      input: JSON.stringify({
        conversationId: "conv-multi",
        cwd: outsideDir,
        lastUserInput: "Add a2.txt in repoA",
      }),
    });
    assert.equal(stop2.status, 0);

    const cpsA2 = JSON.parse(runCli(["checkpoints", "--repo", repoA, "--json"], { cwd: outsideDir, env }).stdout);
    const cpsB2 = JSON.parse(runCli(["checkpoints", "--repo", repoB, "--json"], { cwd: outsideDir, env }).stdout);
    assert.equal(cpsA2.length, 2);
    assert.equal(cpsA2[0].turn_num, 1);
    assert.equal(cpsB2.length, 1);
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

test("prune requires a scope and preserves other projects and replaced refs", () => {
  const {base, repo, memHome, env} = setupTestEnv();
  try {
    env.GIT_AUTHOR_DATE = env.GIT_COMMITTER_DATE = "2025-01-01T00:00:00Z";
    const other = path.join(base, "other");
    git(["clone", "-q", repo, other], base);
    git(["config", "user.name", "Fixture"], other);
    git(["config", "user.email", "fixture@example.invalid"], other);
    const outside = (args) => runCli(args, {cwd: base, env});
    for (const root of [repo, other]) {
      const payload = {cwd: root, session_id: "prune"};
      runCli(["hook", "codex", "SessionStart"], {cwd: root, env, input: JSON.stringify(payload)});
    }
    const list = () => JSON.parse(outside(["checkpoints", "--all", "--json"]).stdout);
    // Recreate the legacy same-name refs in different repositories.
    const ref = "refs/umbra/codex/prune/turn-0";
    const rows = list();
    assert.equal(rows.length,2);
    assert.equal(rows[0].commit_sha,rows[1].commit_sha);
    assert.notEqual(rows[0].id,rows[1].id);
    assert.notEqual(rows[0].git_ref,rows[1].git_ref);
    for (const row of rows) {
      git(["update-ref",ref,row.git_ref],row.repo_root);
      git(["update-ref","-d",row.git_ref],row.repo_root);
    }
    const {DatabaseSync} = process.getBuiltinModule("node:sqlite");
    const history = new DatabaseSync(path.join(memHome, "history", "state.sqlite"));
    try {
      assert.equal(history.prepare("UPDATE turn_checkpoints SET git_ref=?, created_at='2001-01-01'").run(ref).changes, 2);
    } finally { history.close(); }
    assert.match(outside(["rewind",ref]).stderr, /Ambiguous checkpoint/);
    const ambiguous = outside(["rewind",ref,"--apply"]);
    assert.notEqual(ambiguous.status, 0);
    assert.match(ambiguous.stderr, /Ambiguous checkpoint/);
    for (const args of [[], ["--all","--repo",repo], [repo]]) {
      const res = outside(["prune", ...args]);
      assert.notEqual(res.status, 0);
      assert.match(res.stderr, /--repo/);
      assert.equal(list().length, 2);
    }
    assert.equal(outside(["prune","--repo",repo]).status, 0);
    assert.equal(list().length, 1);
    assert.equal(git(["for-each-ref","--format=%(refname)",ref],repo), "");
    const original = git(["rev-parse",ref],other);
    git(["update-ref",ref,"HEAD"],other);
    assert.notEqual(outside(["prune","--all"]).status, 0);
    assert.equal(git(["rev-parse",ref],other),git(["rev-parse","HEAD"],other));
    assert.equal(list().length, 1);
    git(["update-ref",ref,original],other);
    assert.equal(outside(["prune","--all"]).status, 0);
    assert.equal(list().length, 0);
  } finally {
    rmSync(base, {recursive:true, force:true});
  }
});

test("rewind restores exact names, renames and directory transitions without changing the index", () => {
  const {base, repo, env} = setupTestEnv();
  try {
    git(["config","diff.renames","true"],repo);
    const payload = JSON.stringify({cwd: repo, session_id: "restore"});
    runCli(["hook","codex","SessionStart"], {cwd:repo, env, input:payload});
    const ref = git(["for-each-ref","--format=%(refname)","refs/umbra/checkpoint"],repo);
    assert.ok(ref);
    git(["mv","app.js","renamed.js"],repo);
    for (const name of [" spaces.txt ", "tab\there", "two\nlines", "café", "-option"]) {
      writeFileSync(path.join(repo,name),"fixture");
    }
    const index = git(["write-tree"],repo);
    const rewind = (...args) => runCli(["rewind",ref,...args], {cwd:repo,env});
    assert.match(rewind().stdout,/Dry run/);
    assert.ok(existsSync(path.join(repo,"renamed.js")));
    const result = rewind("--apply");
    assert.equal(result.status,0,result.stderr);
    assert.match(rewind().stdout,/already matches/);
    assert.equal(git(["write-tree"],repo),index);
    assert.equal(readFileSync(path.join(repo,".env"),"utf8"),"API_KEY=supersecretvalue123\n");
    rmSync(path.join(repo,"app.js"));
    mkdirSync(path.join(repo,"app.js"));
    writeFileSync(path.join(repo,"app.js","nested"),"nested");
    assert.match(rewind().stdout, /Dry run/);
    assert.equal(rewind("--apply").status,0);
    assert.match(rewind().stdout,/already matches/);
    assert.equal(git(["write-tree"],repo),index);
  } finally {
    rmSync(base,{recursive:true, force:true});
  }
});

test("parallel prompts and edits survive rotation and committed batch replay", async t => {
  const { base, repo, memHome, env } = setupTestEnv();
  t.after(() => rmSync(base, { recursive: true, force: true }));
  env.UMBRA_COORD = "off";
  const state = () => JSON.parse(readFileSync(path.join(memHome, "session-state.json"))).sessions;
  function hook(event, id, payload) {
    return new Promise((resolve, reject) => {
      const child = spawn(CLI, ["hook", "codex", event], {
        cwd: repo, env: { ...process.env, ...env }, stdio: ["pipe", "ignore", "inherit"],
      });
      child.on("error", reject);
      child.on("close", code => code === 0 ? resolve() : reject(Error("hook failed " + code)));
      child.stdin.end(JSON.stringify({ cwd: repo, session_id: "s" + id, ...payload }));
    });
  }
  const ids = Array.from({ length: 8 }, (_, i) => i);
  await Promise.all(ids.map(i => hook("UserPromptSubmit", i, { prompt: "prompt " + i })));
  const sessions = state();
  for (const i of ids) assert.equal(sessions["codex:s" + i].lastPrompt, "prompt " + i);
  const paths = ids.map(i => "edit" + i + ".js");
  await Promise.all(paths.map(file => hook("PostToolUse", 0, {
    tool_name: "apply_patch", tool_input: { patch: "*** Begin Patch\n*** Update File: " + file + "\n@@\n*** End Patch" },
  })));
  assert.deepEqual(Object.values(state()["codex:s0"].turnSpooledByRepo).flat().sort(), paths);
  const spool = path.join(memHome, "spool.jsonl");
  const rows = readFileSync(spool, "utf8").trim().split("\n");
  assert.equal(rows.length, paths.length);
  const sync = () => {
    const result = runCli(["sync"], { cwd: repo, env });
    assert.equal(result.status, 0, result.stderr);
  };
  sync();
  // Simulate a crash between COMMIT and unlink, plus a backlog larger than argv.
  const event = JSON.parse(rows[0]);
  const rotated = path.join(memHome, "spool.123.456.jsonl");
  writeFileSync(rotated, rows.join("\n") + "\n" + JSON.stringify({
    ...event, id: "extra", file_path: "extra!_%.js", hunk_headers: "a".repeat(300000),
  }) + "\n{");
  sync();
  assert.ok(!existsSync(rotated));
  assert.ok(existsSync(rotated + ".damaged"));
  const found = runCli(["search", "--history", ".js", "--json"], { cwd: repo, env });
  assert.equal(JSON.parse(found.stdout).length, paths.length + 1);
  for (const args of [["why"], ["search", "--history"]]) {
    for (const term of ["edit_.js", "edit%.js"]) {
      const result = runCli([...args, term, "--json"], { cwd: repo, env });
      assert.equal(result.status, 0, result.stderr);
      assert.deepEqual(JSON.parse(result.stdout), []);
    }
    const literal = runCli([...args, "!_%.JS", "--json"], { cwd: repo, env });
    assert.equal(literal.status, 0, literal.stderr);
    assert.deepEqual(JSON.parse(literal.stdout).map(r => r.file_path ?? r.target), ["extra!_%.js"],args[0]);
  }
  const statePath = path.join(memHome, "session-state.json");
  writeFileSync(statePath, "{");
  await hook("UserPromptSubmit", 9, { prompt: "preserve" });
  assert.equal(readFileSync(statePath, "utf8"), "{");
});

function installFixture(home) {
  const file = path.join(home, ".local/lib/umbra/umbra-native");
  mkdirSync(path.dirname(file), {recursive:true});
  copyFileSync(CLI, file);
  return (...args) => spawnSync(file, ["setup",
    ...(args.includes("--rollback") ? ["--remove"] : []),
    ...(args.includes("--dry-run") ? [] : ["--apply"])],
    {env:{HOME:home,UMBRA_LAB:home}, encoding:"utf8"});
}

test("installer preserves existing hooks, quotes paths and safely reverses a repeat install", t => {
  const base = mkdtempSync(path.join(os.tmpdir(), "umbra-install-"));
  t.after(() => rmSync(base, { recursive: true, force: true }));
  const HOME = path.join(realpathSync(base), "Test User's Home");
  const env={HOME,UMBRA_LAB:HOME};
  const run = installFixture(HOME);
  const bin = path.join(HOME, ".local/bin/umbra");
  assert.match(run("--dry-run").stdout,/No supported hooks selected/);
  assert.ok(!existsSync(bin));
  const codex = path.join(HOME, ".codex/hooks.json");
  const ag = path.join(HOME, ".gemini/config/plugins/umbra/hooks.json");
  const prior = { hooks: { Stop: [{ hooks: [{ type: "command", command: "echo keep" }] }] }, unrelated: true };
  for (const file of [codex, ag]) mkdirSync(path.dirname(file), { recursive: true });
  writeFileSync(codex, JSON.stringify(prior));
  writeFileSync(ag, "{");
  assert.notEqual(run().status, 0);
  assert.ok(!existsSync(bin));
  writeFileSync(ag, '{"other":{}}');
  assert.equal(run("--dry-run").status, 0);
  assert.ok(!existsSync(bin));
  const installed = run();
  assert.equal(installed.status, 0, installed.stderr);
  assert.match(installed.stdout,/antigravity · enable/);
  assert.match(installed.stdout,/codex · review/);
  assert.match(installed.stdout,/Verify delivery/);
  assert.doesNotMatch(installed.stdout,/hermes · enable/);
  assert.match(run().stdout, /Already current/);
  assert.equal(spawnSync(bin, ["--version"], { env: { HOME, PATH: "/usr/bin:/bin" } }).status, 0);
  const read = file => readFileSync(file, "utf8");
  const saved = read(codex);
  const original = JSON.parse(saved);
  const matcher = original.hooks.PostToolUse[0].matcher;
  assert.ok(matcher.includes("exec_command"));
  const legacy = "apply_patch|Write|Edit|write_file|edit_file|create_file|Bash|shell";
  for (const [old, shared] of [[legacy, false], ["custom", false], [legacy, true]]) {
    const copy = JSON.parse(saved);
    const group = copy.hooks.PostToolUse[0];
    group.matcher = old;
    if (shared) group.hooks.push({ type: "command", command: "echo keep" });
    writeFileSync(codex, JSON.stringify(copy));
    const preview = run("--dry-run");
    assert.equal(preview.status, 1);
    assert.match(preview.stderr,/Changed since installation/);
    assert.equal(JSON.parse(read(codex)).hooks.PostToolUse[0].matcher, old);
  }
  writeFileSync(codex, saved);
  const agSaved = read(ag);
  const agMatcher = JSON.parse(agSaved).umbra.PostToolUse[0].matcher;
  assert.ok(agMatcher.includes("list_dir") && agMatcher.includes("search_files"));
  const oldAg = "edit_file|write_file|replace_file_content|write_to_file|multi_replace_file_content|read_file|view_file|view_code_item|grep_search|find_by_name|run_command";
  for (const [old, shared] of [[oldAg,false], [oldAg,true], ["custom",false]]) {
    const copy = JSON.parse(agSaved);
    const group = copy.umbra.PostToolUse[0];
    group.matcher = old;
    if (shared) group.hooks.push({type:"command",command:"echo keep"});
    writeFileSync(ag,JSON.stringify(copy));
    const preview = run("--dry-run");
    assert.equal(preview.status,1);
    assert.match(preview.stderr,/Changed since installation/);
    assert.equal(JSON.parse(read(ag)).umbra.PostToolUse[0].matcher,old);
    if (!shared && old === oldAg) assert.notEqual(run().status,0,"preserve installer drift guard");
  }
  writeFileSync(ag,agSaved);
  assert.equal(JSON.parse(read(ag)).umbra.PreInvocation.length, 1);
  const config = JSON.parse(saved);
  assert.equal(config.unrelated, true);
  assert.deepEqual(config.hooks.Stop[0], prior.hooks.Stop[0]);
  assert.equal(config.hooks.Stop.length, 2);
  assert.deepEqual(JSON.parse(read(ag)).other, {});
  const cmd = config.hooks.Stop[1].hooks[0].command;
  assert.equal(spawnSync("/bin/sh", ["-c", cmd.replace(/ hook codex Stop$/, " --version")], { env }).status, 0);
  writeFileSync(codex, "{}");
  assert.notEqual(run("--rollback").status, 0);
  assert.notEqual(run().status, 0);
  assert.equal(read(codex),"{}");
  assert.ok(existsSync(bin));
  writeFileSync(codex, saved);
  assert.equal(run("--rollback").status, 0);
  assert.equal(read(codex), JSON.stringify(prior));
  assert.equal(read(ag), '{"other":{}}');
  assert.ok(!existsSync(bin));
  writeFileSync(bin, "other tool");
  assert.notEqual(run().status, 0);
  assert.equal(read(bin), "other tool");
});

test("clean home installs CLI alone, detects each host later and keeps the original rollback", t => {
  const HOME = realpathSync(mkdtempSync(path.join(os.tmpdir(), "umbra-clean-")));
  t.after(() => rmSync(HOME, { recursive: true, force: true }));
  const run = installFixture(HOME);
  const bin = path.join(HOME, ".local/bin/umbra");
  const codex = path.join(HOME, ".codex/hooks.json");
  const ag = path.join(HOME, ".gemini/config/plugins/umbra/hooks.json");
  assert.doesNotMatch(run("--dry-run").stdout, /Detected |Account-wide hooks/);
  assert.ok(!existsSync(bin));
  assert.equal(run().status, 0);
  assert.ok(existsSync(bin) && !existsSync(codex) && !existsSync(ag));
  mkdirSync(path.dirname(codex));
  const preview = run("--dry-run");
  assert.match(preview.stdout, /Account-wide hooks/);
  assert.ok(!existsSync(codex));
  assert.equal(run().status, 0);
  assert.ok(existsSync(codex) && !existsSync(ag));
  mkdirSync(path.join(HOME, ".gemini/config"), {recursive:true});
  assert.equal(run().status, 0);
  assert.ok(existsSync(ag));
  const settings = path.join(HOME, ".claude/settings.json");
  mkdirSync(path.dirname(settings));
  const previous = JSON.stringify({permissions:{deny:["Bash"]},hooks:{SessionStart:[{hooks:[{type:"command",command:"echo existing"}]}]}});
  writeFileSync(settings,previous);
  assert.equal(run().status,0);
  assert.match(run().stdout, /Already current/);
  const installed = readFileSync(settings,"utf8");
  const parsed = JSON.parse(installed);
  assert.deepEqual(parsed.permissions,{deny:["Bash"]});
  assert.equal(parsed.hooks.SessionStart.length,2);
  writeFileSync(settings,previous);
  assert.notEqual(run("--rollback").status,0);
  writeFileSync(settings,installed);
  assert.equal(run("--rollback", "--dry-run").status, 0);
  assert.ok(existsSync(bin));
  assert.equal(run("--rollback").status, 0);
  assert.equal(readFileSync(settings,"utf8"),previous);
  assert.ok(!existsSync(bin) && !existsSync(codex) && !existsSync(ag));
});

test("paused prediction keeps prompts, identity and legacy session names out of new Git metadata", t => {
  const {base,repo,env}=setupTestEnv();
  t.after(()=>rmSync(base,{recursive:true,force:true}));
  const run=(args,input={})=>{
    const result=runCli(args,{cwd:repo,env,input:JSON.stringify(input)});
    assert.equal(result.status,0,result.stderr);
    return result.stdout;
  };
  run(["predict","--off"]);
  const refs=kind=>git(["for-each-ref","--format=%(refname)","refs/umbra/"+kind],repo).split("\n");
  const inspect=(ref,kind,message)=>{
    assert.match(ref,new RegExp("^refs/umbra/"+kind+"/[0-9a-f-]{36}$"));
    const raw=git(["cat-file","commit",ref],repo);
    assert.equal(raw.split("\n\n").slice(1).join("\n\n"),message);
    assert.doesNotMatch(raw,/private-marker|private-session|Test User|test@example/);
    for (const who of ["author","committer"]) assert.ok(raw.includes(who+" Umbra <snapshot@umbra.invalid>"));
  };
  writeFileSync(path.join(repo,"draft.txt"),"untracked");
  const start=id=>run(["hook","antigravity","SessionStart"],{
    cwd:repo,conversationId:id,lastUserInput:"private-marker",transcriptPath:path.join(base,"private-marker")
  });
  start("private-session");
  start("private-session");
  const [first]=refs("checkpoint");
  assert.equal(refs("checkpoint").length,1);
  assert.equal(git(["show",first+":draft.txt"],repo),"untracked");
  assert.ok(!git(["ls-tree","--name-only",first],repo).split("\n").includes(".env"));
  start("other-session");
  const checkpoints=refs("checkpoint");
  assert.equal(checkpoints.length,2);
  for (const ref of checkpoints) inspect(ref,"checkpoint","Umbra checkpoint");
  const rows=JSON.parse(run(["checkpoints","--session","private-session","--json"]));
  assert.equal(rows.length,1);
  assert.equal(rows[0].git_ref,first);
  assert.equal(rows[0].prompt_excerpt,"private-marker");
  const old="refs/umbra/antigravity/private-session/turn-0";
  git(["update-ref",old,first],repo);
  writeFileSync(path.join(repo,"app.js"),"modified");
  run(["rewind",old]);
  run(["rewind",old,"--apply"]);
  const [safety]=refs("safety");
  inspect(safety,"safety","Umbra safety snapshot");
  assert.equal(git(["show",safety+":app.js"],repo),"modified");
  assert.equal(git(["rev-parse",old],repo),git(["rev-parse",first],repo));
  assert.equal(JSON.parse(run(["predict","--stats","--json"])).mode,"off");
});

test("read hook asks Git only for the checkout root and records the nested project", t => {
  const {base, repo, env} = setupTestEnv();
  t.after(() => rmSync(base, {recursive:true, force:true}));
  const nested = path.join(repo, "nested");
  git(["clone","-q",repo,nested],repo);
  const trace = path.join(base,"trace.jsonl");
  const result = runCli(["hook","codex","PostToolUse"], {
    cwd:repo,env:{...env,GIT_TRACE2_EVENT:trace},
    input:JSON.stringify({session_id:"fixture",cwd:repo,tool_name:"Read",
      tool_input:{file_path:path.join(nested,"app.js")}})
  });
  assert.equal(result.status,0,result.stderr);
  assert.deepEqual(JSON.parse(result.stdout),{});
  assert.equal(existsSync(trace),false);
  for (const [cwd,count] of [[nested,1],[repo,0]]) {
    const report = runCli(["predict","--stats","--json"],{cwd,env});
    assert.equal(report.status,0,report.stderr);
    assert.equal(JSON.parse(report.stdout).eligible_events,count);
  }
});

test("same session keeps turn evidence distinct in two checkouts", () => {
  const {base, repo, env} = setupTestEnv();
  try {
    const wt = path.join(base, "linked");
    git(["worktree","add","-q","-b","topic",wt], repo);
    for (const cwd of [repo, wt]) {
      const input = JSON.stringify({cwd, session_id: "same"});
      for (const event of ["SessionStart","Stop"]) {
        if (event === "Stop") writeFileSync(path.join(cwd,"app.js"), path.basename(cwd));
        const r = runCli(["hook","codex",event], {cwd,env,input});
        assert.equal(r.status,0,r.stderr);
      }
    }
    const why = runCli(["why","app.js","--json"],{cwd:wt,env});
    assert.equal(why.status,0,why.stderr);
    const rows = JSON.parse(why.stdout);
    assert.equal(new Set(rows.map(r => r.git_branch)).size,2);
  } finally { rmSync(base,{recursive:true,force:true}); }
});

test("linked Git worktrees share canonical repository provenance, stats, and worktree-local rewind", () => {
  const {base, repo, env} = setupTestEnv();
  try {
    const wtDir = path.join(base, "repo-wt");
    git(["worktree", "add", "-q", "-b", "feat-branch", wtDir], repo);

    const startRes = runCli(["hook", "codex", "SessionStart"], {
      cwd: wtDir,
      env,
      input: JSON.stringify({ cwd: wtDir, session_id: "wt-sess", prompt: "Start worktree" }),
    });
    assert.equal(startRes.status, 0, startRes.stderr);

    writeFileSync(path.join(wtDir, "app.js"), "console.log('wt-v1');\n");
    const postRes = runCli(["hook", "codex", "PostToolUse"], {
      cwd: wtDir,
      env,
      input: JSON.stringify({
        cwd: wtDir,
        session_id: "wt-sess",
        tool_name: "Edit",
        prompt: "Update app in worktree",
        tool_input: { file_path: path.join(wtDir, "app.js") },
      }),
    });
    assert.equal(postRes.status, 0, postRes.stderr);

    const stopRes = runCli(["hook", "codex", "Stop"], {
      cwd: wtDir,
      env,
      input: JSON.stringify({ cwd: wtDir, session_id: "wt-sess" }),
    });
    assert.equal(stopRes.status, 0, stopRes.stderr);

    const stats = JSON.parse(runCli(["stats", "--all", "--json"], { cwd: base, env }).stdout);
    assert.equal(stats.repoCount, 1);
    assert.ok(stats.provenanceCount >= 1);
    assert.ok(stats.checkpointCount >= 1);

    const whyRows = JSON.parse(runCli(["why", "app.js", "--json"], { cwd: repo, env }).stdout);
    assert.ok(whyRows.length >= 1);
    assert.equal(whyRows[0].repo_name, "repo");
    assert.equal(whyRows[0].git_branch, "feat-branch");

    const cpRows = JSON.parse(runCli(["checkpoints", "--json"], { cwd: repo, env }).stdout);
    assert.ok(cpRows.length >= 1);
    assert.equal(cpRows[0].repo_name, "repo");
    assert.equal(cpRows[0].git_branch, "feat-branch");

    const targetCp = cpRows[0].id;
    writeFileSync(path.join(wtDir, "app.js"), "console.log('wt-v2-dirty');\n");
    assert.match(runCli(["diff-turn", targetCp], { cwd: wtDir, env }).stdout, /wt-v2-dirty/);
    assert.match(runCli(["rewind", targetCp], { cwd: base, env }).stdout, /Dry run/);
    const outside = runCli(["rewind", targetCp, "--apply"], { cwd: base, env });
    assert.notEqual(outside.status, 0);
    assert.match(outside.stderr, /--repo/);
    assert.notEqual(runCli(["prune", "--days", "0"], { cwd: wtDir, env }).status, 0);
    assert.match(runCli(["diff-turn", targetCp], { cwd: wtDir, env }).stdout, /wt-v2-dirty/);
    assert.match(runCli(["rewind", targetCp], { cwd: wtDir, env }).stdout, /Dry run/);
    const rewindRes = runCli(["rewind", targetCp, "--apply"], { cwd: wtDir, env });
    assert.equal(rewindRes.status, 0, rewindRes.stderr);
    assert.equal(readFileSync(path.join(wtDir, "app.js"), "utf8"), "console.log('wt-v1');\n");
    assert.equal(readFileSync(path.join(repo, "app.js"), "utf8"), "console.log('v0');\n");
    // Older versions stored the linked path on checkpoint rows.
    const { DatabaseSync } = process.getBuiltinModule("node:sqlite");
    const db = new DatabaseSync(path.join(env.UMBRA_HOME, "history", "state.sqlite"));
    try {
      db.prepare("UPDATE turn_checkpoints SET repo_root=? WHERE id=?").run(wtDir, targetCp);
    } finally { db.close(); }
    const legacy = runCli(["rewind", targetCp, "--repo", wtDir], {cwd:base,env});
    assert.equal(legacy.status, 0, legacy.stderr);
    assert.match(legacy.stdout, /already matches/);
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});

test("prune --missing-repos removes deleted repository records and preserves live repos", () => {
  const {base, repo, env} = setupTestEnv();
  try {
    const gone = path.join(base, "gone-repo");
    git(["clone", "-q", repo, gone], base);
    git(["config", "user.name", "Test User"], gone);
    git(["config", "user.email", "test@example.com"], gone);

    for (const dir of [repo, gone]) {
      const sRes = runCli(["hook", "codex", "SessionStart"], {
        cwd: dir,
        env,
        input: JSON.stringify({ cwd: dir, session_id: `sess-${path.basename(dir)}`, prompt: "Init" }),
      });
      assert.equal(sRes.status, 0, sRes.stderr);
      writeFileSync(path.join(dir, "app.js"), `console.log('${path.basename(dir)}');\n`);
      const pRes = runCli(["hook", "codex", "PostToolUse"], {
        cwd: dir,
        env,
        input: JSON.stringify({
          cwd: dir,
          session_id: `sess-${path.basename(dir)}`,
          tool_name: "Edit",
          prompt: "Edit app",
          tool_input: { file_path: path.join(dir, "app.js") },
        }),
      });
      assert.equal(pRes.status, 0, pRes.stderr);
      const stopRes = runCli(["hook", "codex", "Stop"], {
        cwd: dir,
        env,
        input: JSON.stringify({ cwd: dir, session_id: `sess-${path.basename(dir)}` }),
      });
      assert.equal(stopRes.status, 0, stopRes.stderr);
    }

    rmSync(gone, { recursive: true, force: true });

    for (const badArgs of [["--missing-repos", "--repo", repo], ["--missing-repos", "--days", "7"], ["--missing-repos", "--all"]]) {
      const bad = runCli(["prune", ...badArgs], { cwd: base, env });
      assert.notEqual(bad.status, 0);
    }

    assert.notEqual(runCli(["prune", "--apply"], {cwd:repo,env}).status, 0);
    const preview = () => runCli(["prune", "--missing-repos"], {cwd:base,env});
    const before = preview();
    assert.equal(before.status, 0, before.stderr);
    assert.match(before.stdout, /Preview .*1 missing/);
    assert.ok(before.stdout.includes(gone));
    assert.equal(preview().stdout, before.stdout);
    symlinkSync(path.join(base, "offline"), gone);
    const apply = () => runCli(["prune","--missing-repos","--apply"], {cwd:base,env});
    assert.match(apply().stdout, /Pruned 0 missing/);
    rmSync(gone);
    const { DatabaseSync } = process.getBuiltinModule("node:sqlite");
    const db = new DatabaseSync(path.join(env.UMBRA_HOME,"history","state.sqlite"));
    try {
      const move = db.prepare("UPDATE turn_checkpoints SET repo_root=? WHERE repo_root=?");
      const offline = path.join(base, "offline", "project");
      const count = move.run(offline, gone).changes;
      assert.ok(count > 0);
      assert.ok(!preview().stdout.includes(offline));
      assert.equal(move.run(gone, offline).changes, count);
    } finally { db.close(); }
    const pruneRes = apply();
    assert.equal(pruneRes.status, 0, pruneRes.stderr);
    assert.match(pruneRes.stdout, /Pruned 1 missing repo\(s\):/);

    const stats = JSON.parse(runCli(["stats", "--all", "--json"], { cwd: base, env }).stdout);
    assert.equal(stats.repoCount, 1);
    const cps = JSON.parse(runCli(["checkpoints", "--all", "--json"], { cwd: base, env }).stdout);
    assert.ok(cps.length >= 1);
    assert.ok(cps.every((r) => r.repo_name === "repo"));
  } finally {
    rmSync(base, { recursive: true, force: true });
  }
});
test("Antigravity directory and search aliases stay observations, never edits", () => {
  const {base,repo,env}=setupTestEnv();
  try {
    const hook=(name,args)=>runCli(["hook","antigravity","PostToolUse"],{cwd:repo,env,
      input:JSON.stringify({conversationId:"reader",workspacePaths:[repo],toolCall:{name,args}})});
    for (const [name,args] of [
      ["list_dir",{DirectoryPath:repo}],
      ["search_files",JSON.stringify({searchPath:repo,query:"private-fixture"})],
      ["view_file_outline",{filePath:path.join(repo,"app.js")}],
      ["run_command",{command_line:"cargo test --locked",working_directory:repo}],
      ["search_text",{path:repo,SearchPath:base}],
      ["list_dir","{"],
    ]) {
      const r=hook(name,args);
      assert.equal(r.status,0,r.stderr);
    }
    const stats=runCli(["predict","--stats","--json"],{cwd:repo,env});
    assert.equal(stats.status,0,stats.stderr);
    assert.deepEqual(JSON.parse(stats.stdout).actions,{inspect:2,search:1,attempt:1});
    assert.ok(!stats.stdout.includes("private-fixture"));
    assert.equal(JSON.parse(runCli(["stats","--json"],{cwd:repo,env}).stdout).provenanceCount,0);
  } finally {rmSync(base,{recursive:true,force:true});}
});

for (const [kind, broken] of [
  ["oversized", () => "x".repeat(8 * 1024 * 1024 + 1)],
  ["incomplete", () => JSON.stringify({ type:"provenance", id:"missing" })],
]) {
  test("spool damage isolates " + kind + " rows without losing neighbours", t => {
    const {base, repo, memHome, env} = setupTestEnv();
    t.after(() => rmSync(base, {recursive:true, force:true}));
    const row = id => JSON.stringify({type:"provenance", id, harness:"codex", repo_root:repo,
      repo_name:"repo", session_id:"fixture", created_at:"2026-01-01T00:00:00Z",
      file_path:"sample.py", tool_name:"Edit"});
    const file = path.join(memHome,"spool.123.456.jsonl");
    const batch = [row("first"), broken(), row("last")].join("\n");
    writeFileSync(file, batch);
    const sync = runCli(["sync"], {cwd:repo,env});
    assert.equal(sync.status,0,sync.stderr);
    assert.equal(readFileSync(file+".damaged","utf8"),batch);
    const why = runCli(["why","sample.py","--json"],{cwd:repo,env});
    assert.deepEqual(JSON.parse(why.stdout).map(r=>r.id).sort(),["first","last"]);
  });
}

test("checkpoint metadata excludes sensitive filenames alongside ordinary changes", t => {
  const {base,repo,env}=setupTestEnv();
  t.after(()=>rmSync(base,{recursive:true,force:true}));
  for(const event of ["SessionStart","Stop"]){
    if(event==="Stop"){
      writeFileSync(path.join(repo,"app.js"),"updated");
      writeFileSync(path.join(repo,"client-credentials.json"),"fixture");
    }
    const r=runCli(["hook","codex",event],{cwd:repo,env,input:JSON.stringify({session_id:"fixture",cwd:repo})});
    assert.equal(r.status,0,r.stderr);
  }
  const rows=JSON.parse(runCli(["checkpoints","--json"],{cwd:repo,env}).stdout);
  assert.ok(rows.some(r=>r.changed_files.includes("app.js")));
  assert.ok(rows.every(r=>!r.changed_files.includes("credentials")));
});

test("conflicting history identities still roll back the entire batch", t => {
  const {base,repo,memHome,env}=setupTestEnv();
  t.after(()=>rmSync(base,{recursive:true,force:true}));
  const row = file_path => JSON.stringify({type:"provenance",id:"same",harness:"codex",
    repo_root:repo,repo_name:"repo",session_id:"fixture",created_at:"2026-01-01T00:00:00Z",
    file_path,tool_name:"Edit"});
  const batch = [row("first.py"),row("second.py")].join("\n");
  const file = path.join(memHome,"spool.123.456.jsonl");
  writeFileSync(file,batch);
  const result = runCli(["sync"],{cwd:repo,env});
  assert.notEqual(result.status,0);
  assert.equal(readFileSync(file,"utf8"),batch);
  const {DatabaseSync} = process.getBuiltinModule("node:sqlite");
  const db = new DatabaseSync(path.join(memHome,"history","state.sqlite"),{readOnly:true});
  try {
    assert.equal(db.prepare("SELECT count(*) AS n FROM edit_provenance").get().n,0);
  } finally { db.close(); }
});

test("setup discovers custom clients and configured Hermes profiles without granting repositories", t => {
  const HOME = realpathSync(mkdtempSync(path.join(os.tmpdir(), "umbra-profiles-")));
  t.after(() => rmSync(HOME, { recursive:true, force:true }));
  installFixture(HOME);
  const env = {HOME, UMBRA_LAB:HOME, CODEX_HOME:path.join(HOME,"clients/codex"),
    CLAUDE_CONFIG_DIR:path.join(HOME,"clients/claude"), HERMES_HOME:path.join(HOME,"clients/hermes")};
  const run = (...args) => spawnSync(path.join(HOME,".local/lib/umbra/umbra-native"),args,{env,encoding:"utf8"});
  const profile=path.join(env.HERMES_HOME,"profiles/research");
  const embedded=path.join(env.HERMES_HOME,"profiles/mac/plugins/workspace-evidence");
  for (const dir of [profile,embedded,env.CODEX_HOME,env.CLAUDE_CONFIG_DIR]) mkdirSync(dir,{recursive:true});
  const config=path.join(profile,"umbra.json");
  const plugin=path.join(profile,"plugins/hermes-umbra/__init__.py");
  const settings=JSON.stringify({repositories:{sample:path.join(HOME,"sample")}});
  writeFileSync(config,settings,{mode:0o600});
  const custom=env.CODEX_HOME;
  env.CODEX_HOME=path.join(HOME,"../unsafe");
  assert.notEqual(run("setup","--apply").status,0);
  env.CODEX_HOME=custom;
  const preview=run("setup");
  assert.equal(preview.status,0,preview.stderr);
  assert.match(preview.stdout,/existing host integration/);
  assert.match(preview.stdout,/unavailable checkout for alias sample/);
  assert.match(preview.stdout,/First setup/);
  assert.match(preview.stdout,/hermes · enable hermes-umbra/);
  assert.doesNotMatch(preview.stdout,/antigravity · enable/);
  assert.ok(!existsSync(plugin));
  const apply=run("setup","--apply");
  assert.equal(apply.status,0,apply.stderr);
  assert.ok(existsSync(plugin) && existsSync(path.join(custom,"hooks.json")));
  assert.ok(existsSync(path.join(env.CLAUDE_CONFIG_DIR,"settings.json")));
  assert.ok(!existsSync(path.join(HOME,".codex")));
  assert.ok(!existsSync(path.join(env.HERMES_HOME,"plugins/hermes-umbra")));
  assert.ok(!existsSync(path.join(embedded,"../hermes-umbra")));
  assert.match(run("doctor","--setup").stdout,/Already current/);
  assert.equal(run("setup","--remove","--apply").status,0);
  assert.equal(readFileSync(config,"utf8"),settings);
  assert.equal(run("setup","--apply").status,0);
  rmSync(profile,{recursive:true});
  assert.match(run("doctor","--setup").stdout,/Retire 3/);
  delete env.CODEX_HOME;
  const partial=run("setup","--remove","--apply");
  assert.equal(partial.status,1);
  assert.match(partial.stderr,/Partial disconnect/);
  assert.ok(!existsSync(path.join(env.CLAUDE_CONFIG_DIR,"settings.json")));
  assert.ok(existsSync(path.join(custom,"hooks.json")));
  env.CODEX_HOME=custom;
  assert.equal(run("setup","--remove","--apply").status,0);
  assert.ok(!existsSync(path.join(custom,"hooks.json")));
  assert.ok(!existsSync(plugin));
});
