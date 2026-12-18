import { PYTHON, TOOL_PATH } from "./runtime.mjs";
import {commands,coordinate} from "./coord.mjs";
import { shared } from "./shared.mjs";
import { execFileSync, spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { readLessons } from "./lessons.mjs";
import { existsSync, mkdtempSync, realpathSync, rmdirSync, readFileSync, rmSync, lstatSync, statSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, resolve } from "node:path";
import { DB_PATH, MEMORY_HOME, SPOOL_PATH, drainSpool, historyQuery, pruneMissingHistory, sqlQuote } from "./db.mjs";
import { buildWorkingTreeSha, changedPaths, execGit, getCanonicalRepoRoot, getRepoRoot, writeSnapshot } from "./git.mjs";
import {
  COMMAND_HELP,
  CliError,
  VERSION,
  formatCliError,
  parseFlags,
  parseIntFlag,
  renderCommandHelp,
  renderTopHelp,
  suggestCommand,
} from "./help.mjs";
import { handleHook } from "./hooks.mjs";
import { scrubSecrets, singleLine } from "./redact.mjs";

function resolveCanonicalRepo(flags) {
  const checkoutRoot = resolveExplicitRepo(flags);
  if (!checkoutRoot) return null;
  return getCanonicalRepoRoot(checkoutRoot) || checkoutRoot;
}

function resolveRepoFilter(flags) {
  if (flags.all) return null;
  return resolveCanonicalRepo(flags);
}

function isMissingDir(path) {
  try {
    lstatSync(path);
    return false;
  } catch (err) {
    return err?.code === "ENOENT" && isAbsolute(path) && statSync(dirname(path), {throwIfNoEntry:false})?.isDirectory();
  }
}

function resolveExplicitRepo(flags) {
  if (typeof flags.repo !== "string") {
    return getRepoRoot(process.cwd());
  }
  const abs = resolve(flags.repo);
  if (!existsSync(abs)) {
    throw new CliError(`Repository path does not exist: ${abs}`, {
      hint: "Pass an existing Git repository path to --repo.",
      code: 1,
    });
  }
  const root = getRepoRoot(abs);
  if (!root) {
    throw new CliError(`Path is not inside a Git repository: ${abs}`, {
      hint: "Pass a valid Git repository path to --repo.",
      code: 1,
    });
  }
  return root;
}

function resolveCheckpointRef(refOrId, repoRoot, checkoutRoot = null) {
  drainSpool();
  const rows = historyQuery(
    `SELECT id, repo_root, git_ref, tree_sha, commit_sha, base_head
     FROM turn_checkpoints
     WHERE (id = ${sqlQuote(refOrId)} OR git_ref = ${sqlQuote(refOrId)})
       ${repoRoot ? `AND repo_root IN (${sqlQuote(repoRoot)}, ${sqlQuote(checkoutRoot || repoRoot)})` : ""}
     ORDER BY created_at DESC
     LIMIT 2;`,
    { readonly: true },
  );
  if (rows.length > 1) {
    throw new CliError("Ambiguous checkpoint. Run in its checkout or specify --repo <path>.");
  }
  if (rows.length > 0) return rows[0];

  const targetRoot = checkoutRoot || repoRoot;
  if (!targetRoot) {
    throw new CliError(
      `Checkpoint "${refOrId}" not found (not inside a Git repository, and no matching checkpoint ID/ref in local history).`,
      {
        hint: 'Run inside a Git repository, pass --repo <path>, or run "umbra checkpoints --all" to list valid IDs.',
        code: 1,
      },
    );
  }
  const commitSha = (execGit(["rev-parse", "--verify", refOrId], { cwd: targetRoot, allowFailure: true }) || "").trim();
  if (!commitSha) {
    throw new CliError(`Checkpoint "${refOrId}" not found in repo "${basename(targetRoot)}".`, {
      hint: 'Run "umbra checkpoints" (or "umbra checkpoints --all") to list valid checkpoint IDs and refs.',
      code: 1,
    });
  }
  const treeSha = execGit(["rev-parse", `${commitSha}^{tree}`], { cwd: targetRoot }).trim();
  return { id: refOrId, repo_root: targetRoot, git_ref: refOrId, tree_sha: treeSha, commit_sha: commitSha };
}

function cmdWhy(positionals, flags) {
  const target = positionals[0];
  if (!target) {
    throw new CliError("Missing required <file> argument.", {
      usage: COMMAND_HELP.why.usage,
      hint: "Example: umbra why src/auth.ts --limit 5",
      code: 2,
    });
  }
  drainSpool();
  const limit = parseIntFlag(flags, "limit", 10, { min: 1, max: 500 });
  const repoRoot = resolveRepoFilter(flags);
  const cleanTarget = target.replace(/^\.\//, "").replace(/\\/g, "/");
  const where = [
    `(file_path = ${sqlQuote(cleanTarget)} OR file_path LIKE ${sqlQuote(`%/${cleanTarget}`)} OR file_path LIKE ${sqlQuote(`%${cleanTarget}%`)})`,
  ];
  if (repoRoot) where.push(`repo_root = ${sqlQuote(repoRoot)}`);

  const rows = historyQuery(
    `SELECT id, harness, repo_name, file_path, tool_name, git_branch, git_head, hunk_headers, session_id, step_idx, transcript_path, prompt_excerpt, strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
     FROM edit_provenance
     WHERE ${where.join(" AND ")}
     ORDER BY created_at DESC
     LIMIT ${limit};`,
    { readonly: true },
  );

  if (flags.json) {
    console.log(JSON.stringify(rows, null, 2));
    return;
  }
  if (rows.length === 0) {
    const scope = repoRoot ? ` (scoped to repo "${basename(repoRoot)}"; pass --all to query across all repos)` : "";
    console.log(`No provenance found for "${cleanTarget}"${scope}.`);
    return;
  }
  for (const r of rows) {
    const step = r.step_idx >= 0 ? ` @ step ${r.step_idx}` : "";
    const hunks = r.hunk_headers ? ` | ${r.hunk_headers}` : "";
    const tx = r.transcript_path ? `\n    transcript: ${r.transcript_path}` : "";
    console.log(
      `${r.ts} | ${r.harness} | ${r.session_id}${step} | ${r.tool_name} | ${r.file_path}\n    prompt: "${r.prompt_excerpt || "(none)"}"${hunks}${tx}`,
    );
  }
}

function cmdSearch(positionals, flags) {
  const term = positionals[0];
  if (!term) {
    throw new CliError("Missing required <term> argument.", {
      usage: COMMAND_HELP.search.usage,
      hint: 'Example: umbra search "sticky header"',
      code: 2,
    });
  }
  drainSpool();
  const limit = parseIntFlag(flags, "limit", 15, { min: 1, max: 500 });
  const repoRoot = resolveRepoFilter(flags);
  const like = sqlQuote(`%${term}%`);
  const repoCond = repoRoot ? `AND repo_root = ${sqlQuote(repoRoot)}` : "";

  const provRows = historyQuery(
    `SELECT 'provenance' AS kind, harness, repo_name, file_path AS target, session_id, step_idx, prompt_excerpt, hunk_headers AS detail, transcript_path, strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
     FROM edit_provenance
     WHERE (prompt_excerpt LIKE ${like} OR file_path LIKE ${like} OR hunk_headers LIKE ${like}) ${repoCond}
     ORDER BY created_at DESC
     LIMIT ${limit};`,
    { readonly: true },
  );
  const cpRows = historyQuery(
    `SELECT 'checkpoint' AS kind, harness, repo_name, git_ref AS target, session_id, turn_num AS step_idx, prompt_excerpt, changed_files AS detail, transcript_path, strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
     FROM turn_checkpoints
     WHERE (prompt_excerpt LIKE ${like} OR changed_files LIKE ${like} OR git_ref LIKE ${like}) ${repoCond}
     ORDER BY created_at DESC
     LIMIT ${limit};`,
    { readonly: true },
  );

  const combined = [...provRows, ...cpRows].sort((a, b) => b.ts.localeCompare(a.ts)).slice(0, limit);
  if (flags.json) {
    console.log(JSON.stringify(combined, null, 2));
    return;
  }
  if (combined.length === 0) {
    const scope = repoRoot ? ` (scoped to repo "${basename(repoRoot)}"; pass --all to query across all repos)` : "";
    console.log(`No matches for "${term}"${scope}.`);
    return;
  }
  for (const r of combined) {
    console.log(
      `[${r.kind}] ${r.ts} | ${r.harness} | ${r.session_id} | ${r.target}\n    prompt: "${r.prompt_excerpt || "(none)"}"${r.detail ? ` | ${r.detail}` : ""}`,
    );
  }
}

function cmdTranscript(positionals, flags) {
  const txPath = positionals[0];
  if (!txPath) {
    throw new CliError("Missing required <path> argument.", {
      usage: COMMAND_HELP.transcript.usage,
      hint: 'Run "umbra why <file>" to discover transcript paths.',
      code: 2,
    });
  }
  const abs = resolve(txPath);
  if (!existsSync(abs)) {
    throw new CliError(`Transcript file not found: ${abs}`, {
      hint: 'Run "umbra why <file>" to find valid transcript paths.',
      code: 1,
    });
  }
  if (statSync(abs).isDirectory()) {
    throw new CliError(`Expected a JSONL file, but got a directory: ${abs}`, {
      usage: COMMAND_HELP.transcript.usage,
      code: 2,
    });
  }
  const lines = readFileSync(abs, "utf8")
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);
  if (lines.length === 0) {
    console.log(`Transcript is empty: ${abs}`);
    return;
  }
  const parsed = lines.map((line, idx) => {
    try {
      const obj = JSON.parse(line);
      const step = obj.step_index ?? obj.stepIdx ?? obj.step ?? idx;
      return { idx, step, obj };
    } catch {
      return { idx, step: idx, obj: { raw: line } };
    }
  });

  const ctx = parseIntFlag(flags, "context", 3, { min: 0, max: 50 });
  let slice;
  if (flags.step !== undefined) {
    const targetStep = parseIntFlag(flags, "step", 0, { min: 0, max: 1_000_000 });
    let center = parsed.findIndex((p) => Number(p.step) === targetStep);
    if (center === -1) center = Math.min(Math.max(targetStep, 0), parsed.length - 1);
    const start = Math.max(0, center - ctx);
    const end = Math.min(parsed.length, center + ctx + 1);
    slice = parsed.slice(start, end);
  } else {
    slice = parsed.slice(-5);
  }

  for (const item of slice) {
    const o = item.obj;
    const role = o.type || o.role || "entry";
    const summaryParts = [];
    if (o.content) summaryParts.push(singleLine(typeof o.content === "string" ? o.content : JSON.stringify(o.content), 280));
    if (o.message) summaryParts.push(singleLine(typeof o.message === "string" ? o.message : JSON.stringify(o.message), 280));
    if (Array.isArray(o.tool_calls) && o.tool_calls.length > 0) {
      summaryParts.push(`tools: ${o.tool_calls.map((t) => t.name).join(", ")}`);
    }
    if (o.raw) summaryParts.push(singleLine(o.raw, 280));
    console.log(`[step ${item.step}] (${role}) ${scrubSecrets(summaryParts.join(" | ") || "(no text)")}`);
  }
}

function cmdCheckpoints(flags) {
  drainSpool();
  const limit = parseIntFlag(flags, "limit", 20, { min: 1, max: 500 });
  const repoRoot = resolveRepoFilter(flags);
  const where = [];
  if (repoRoot) where.push(`repo_root = ${sqlQuote(repoRoot)}`);
  if (flags.session) where.push(`session_id = ${sqlQuote(flags.session)}`);
  const whereSql = where.length > 0 ? `WHERE ${where.join(" AND ")}` : "";

  const rows = historyQuery(
    `SELECT id, harness, repo_name, repo_root, session_id, turn_num, git_ref, tree_sha, commit_sha, base_head, git_branch, changed_files, prompt_excerpt, strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
     FROM turn_checkpoints
     ${whereSql}
     ORDER BY created_at DESC
     LIMIT ${limit};`,
    { readonly: true },
  );

  if (flags.json) {
    console.log(JSON.stringify(rows, null, 2));
    return;
  }
  if (rows.length === 0) {
    const scope = repoRoot ? ` (scoped to repo "${basename(repoRoot)}"; pass --all to query across all repos)` : "";
    console.log(`No checkpoints recorded${scope}.`);
    return;
  }
  for (const r of rows) {
    console.log(
      `${r.ts} | ${r.id} | ${r.harness} | turn-${r.turn_num} | ${r.git_ref}\n    files: ${r.changed_files || "(baseline)"}\n    prompt: "${r.prompt_excerpt || "(none)"}"`,
    );
  }
}

function cmdDiffTurn(positionals, flags) {
  const ref1 = positionals[0];
  const ref2 = positionals[1];
  if (!ref1) {
    throw new CliError("Missing required <ref-or-id> argument.", {
      usage: COMMAND_HELP["diff-turn"].usage,
      hint: 'Run "umbra checkpoints" to get a checkpoint ID or ref.',
      code: 2,
    });
  }
  const checkoutRoot = resolveExplicitRepo(flags);
  const canonicalRoot = checkoutRoot ? getCanonicalRepoRoot(checkoutRoot) || checkoutRoot : null;
  const cp1 = resolveCheckpointRef(ref1, canonicalRoot, checkoutRoot);
  const workDir = checkoutRoot && canonicalRoot === cp1.repo_root ? checkoutRoot : cp1.repo_root;

  if (ref2) {
    const cp2 = resolveCheckpointRef(ref2, cp1.repo_root, workDir);
    process.stdout.write(execGit(["diff", cp1.tree_sha, cp2.tree_sha], { cwd: workDir }));
    return;
  }
  const currentTree = buildWorkingTreeSha(workDir);
  process.stdout.write(execGit(["diff", cp1.tree_sha, currentTree], { cwd: workDir }));
}

function cmdRewind(positionals, flags) {
  const refOrId = positionals[0];
  if (!refOrId) {
    throw new CliError("Missing required <ref-or-id> argument.", {
      usage: COMMAND_HELP.rewind.usage,
      hint: 'Run "umbra checkpoints" to list IDs. Rewind is a dry-run unless --apply is passed.',
      code: 2,
    });
  }
  const checkoutRoot = resolveExplicitRepo(flags);
  const canonicalRoot = checkoutRoot ? getCanonicalRepoRoot(checkoutRoot) || checkoutRoot : null;
  const cp = resolveCheckpointRef(refOrId, canonicalRoot, checkoutRoot);
  const workDir = checkoutRoot && canonicalRoot === cp.repo_root ? checkoutRoot : cp.repo_root;
  if (flags.apply && !checkoutRoot) {
    throw new CliError("Run rewind --apply in the target checkout or specify --repo.");
  }
  const currentTree = buildWorkingTreeSha(workDir);

  if (currentTree === cp.tree_sha) {
    console.log("Working tree already matches checkpoint.");
    return;
  }

  if (!flags.apply) {
    const stat = execGit(["diff", "--stat", currentTree, cp.tree_sha], { cwd: workDir });
    console.log("Dry run (pass --apply to restore working tree):\n" + stat);
    return;
  }

  const head = execGit(["rev-parse", "--verify", "HEAD"], { cwd: workDir }).trim();
  const {ref:safetyRef, sha:safetyCommit} = writeSnapshot(workDir, currentTree, head, true);
  console.log(`Safety snapshot saved at ${safetyRef} (${safetyCommit.slice(0, 8)}).`);

  // Clear only paths absent from the target before restoring a file over a directory.
  // Never recursively remove a working directory, which can also contain ignored files.
  const addedFiles = changedPaths(workDir, cp.tree_sha, currentTree, true);
  for (const rel of addedFiles) {
    const full = resolve(workDir, rel);
    let parent = dirname(full);
    if (!full.startsWith(`${workDir}/`) || realpathSync(parent) !== parent) {
      throw new CliError("Rewind stopped at an unexpected path. Safety snapshot: " + safetyRef);
    }
    rmSync(full);
    while (parent !== workDir) {
      try {
        rmdirSync(parent);
      } catch (error) {
        if (error.code === "ENOTEMPTY" || error.code === "EEXIST") break;
        throw error;
      }
      parent = dirname(parent);
    }
  }

  const tmpDir = mkdtempSync(join(tmpdir(), "umbra-rewind-"));
  const indexPath = join(tmpDir, "index");
  try {
    const env = { GIT_INDEX_FILE: indexPath };
    execGit(["read-tree", cp.tree_sha], { cwd: workDir, env });
    execGit(["checkout-index", "-a", "-f"], { cwd: workDir, env });
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }

  if (buildWorkingTreeSha(workDir) !== cp.tree_sha) {
    throw new CliError("Rewind did not reproduce the checkpoint. Safety snapshot: " + safetyRef);
  }
  console.log(`Restored working tree to ${cp.git_ref} (${cp.tree_sha.slice(0, 8)}).`);
}

function cmdFork(positionals, flags) {
  const refOrId = positionals[0];
  const targetDir = positionals[1];
  if (!refOrId || !targetDir) {
    throw new CliError("Missing required arguments: <ref-or-id> and <target-dir>.", {
      usage: COMMAND_HELP.fork.usage,
      hint: "Example: umbra fork a1b2c3d4e5f6 ../repo-alt-attempt",
      code: 2,
    });
  }
  const absTarget = resolve(targetDir);
  if (existsSync(absTarget)) {
    throw new CliError(`Target directory already exists: ${absTarget}`, {
      hint: "Choose a new, nonexistent directory path for the forked worktree.",
      code: 1,
    });
  }
  const checkoutRoot = resolveExplicitRepo(flags);
  const canonicalRoot = checkoutRoot ? getCanonicalRepoRoot(checkoutRoot) || checkoutRoot : null;
  const cp = resolveCheckpointRef(refOrId, canonicalRoot, checkoutRoot);
  const workDir = checkoutRoot && canonicalRoot === cp.repo_root ? checkoutRoot : cp.repo_root;
  execGit(["worktree", "add", "--detach", absTarget, cp.commit_sha], { cwd: workDir });
  console.log(`Created detached worktree at ${absTarget} from ${cp.git_ref} (${cp.commit_sha.slice(0, 8)}).`);
}

function cmdPrune(flags, positionals) {
  if (
    positionals.length ||
    (flags.apply && !flags["missing-repos"]) ||
    (flags.all && (flags.repo !== undefined || flags["missing-repos"])) ||
    (flags["missing-repos"] && (flags.repo !== undefined || flags.days !== undefined))
  ) {
    throw new CliError("Use --repo <path>, --all, or --missing-repos, without positional arguments.", {code: 2});
  }
  if (flags["missing-repos"]) {
    drainSpool();
    const rows = pruneMissingHistory(isMissingDir, flags.apply);
    const action = flags.apply ? "Pruned" : "Preview (--apply to delete) found";
    if (!flags.apply) for (const row of rows) console.log("Missing", JSON.stringify(row.repo_root));
    const total = key => rows.reduce((n, row) => n + row[key], 0);
    console.log(`${action} ${rows.length} missing repo(s): ${total("edits")} provenance row(s) and ${total("points")} checkpoint(s).`);
    return;
  }
  const repoRoot = resolveRepoFilter(flags);
  if (repoRoot && repoRoot !== resolveExplicitRepo(flags)) {
    throw new CliError("Shared checkpoints require --repo with the main checkout for age pruning.");
  }
  if (!repoRoot && !flags.all) {
    throw new CliError("Run prune in a Git checkout or specify --repo <path>, --all, or --missing-repos.", {code: 2});
  }
  const days = parseIntFlag(flags, "days", 30, { min: 0, max: 36500 });
  drainSpool();
  const where = [`julianday(created_at) < julianday('now') - ${days}`];
  if (repoRoot) where.push(`repo_root = ${sqlQuote(repoRoot)}`);
  const old = historyQuery(
    `SELECT id, repo_root, git_ref, commit_sha FROM turn_checkpoints WHERE ${where.join(" AND ")};`,
    { readonly: true },
  );
  const removed = [];
  const roots = new Map();
  for (const row of old) {
    // Ref names can be reused. Delete only the exact snapshot selected above.
    if (!roots.has(row.repo_root)) {
      roots.set(
        row.repo_root,
        existsSync(row.repo_root) &&
          getRepoRoot(row.repo_root) === row.repo_root,
      );
    }
    if (!roots.get(row.repo_root) || !row.git_ref.startsWith("refs/umbra/")) continue;
    const result = execGit(["update-ref", "--no-deref", "-d", row.git_ref, row.commit_sha],
      {cwd: row.repo_root, allowFailure: true});
    if (result !== null) removed.push(sqlQuote(row.id));
  }
  for (let i = 0; i < removed.length; i += 500) {
    historyQuery(`DELETE FROM turn_checkpoints WHERE id IN (${removed.slice(i, i+500).join(",")});`);
  }
  console.log(`Pruned ${removed.length} checkpoint(s) older than ${days} day(s).`);
  if (removed.length !== old.length) {
    throw new CliError("Some refs changed or were unavailable. Their records have been retained.");
  }
}

function cmdStats(flags) {
  drainSpool();
  const repoRoot = resolveRepoFilter(flags);
  const where = repoRoot ? `WHERE repo_root = ${sqlQuote(repoRoot)}` : "";
  const prov = historyQuery(
    `SELECT COUNT(*) AS count, COUNT(DISTINCT repo_root) AS repos FROM edit_provenance ${where};`,
    { readonly: true },
  )[0];
  const cps = historyQuery(`SELECT COUNT(*) AS count FROM turn_checkpoints ${where};`, { readonly: true })[0];
  const harnesses = historyQuery(
    `SELECT harness, COUNT(*) AS count FROM edit_provenance ${where} GROUP BY harness ORDER BY count DESC;`,
    { readonly: true },
  );
  const spoolPending = existsSync(SPOOL_PATH)
    ? readFileSync(SPOOL_PATH, "utf8").split("\n").filter(Boolean).length
    : 0;
  const out = {
    memoryHome: MEMORY_HOME,
    dbPath: DB_PATH,
    repoFilter: repoRoot || "(all repos)",
    provenanceCount: Number(prov?.count || 0),
    checkpointCount: Number(cps?.count || 0),
    repoCount: Number(prov?.repos || 0),
    harnesses,
    spoolPending,
  };
  if (flags.json) {
    console.log(JSON.stringify(out, null, 2));
  } else {
    console.log(
      `umbra (${out.repoFilter})\n  DB: ${out.dbPath}\n  Provenance rows: ${out.provenanceCount} across ${out.repoCount} repo(s)\n  Turn checkpoints: ${out.checkpointCount}\n  Pending spool: ${out.spoolPending}`,
    );
    if (harnesses.length > 0) {
      console.log(`  Harnesses: ${harnesses.map((h) => `${h.harness}=${h.count}`).join(", ")}`);
    }
  }
}

export function main() {
  const argv = process.argv.slice(2);
  const cmd = argv[0];

  if (!cmd || cmd === "--help" || cmd === "-h") {
    console.log(renderTopHelp());
    return;
  }

  if (cmd === "--version" || cmd === "-v") {
    console.log(`umbra ${VERSION}`);
    return;
  }

  if (cmd === "help") {
    const topic = argv[1];
    if (!topic) {
      console.log(renderTopHelp());
      return;
    }
    const text = renderCommandHelp(topic);
    if (!text) {
      const suggestion = suggestCommand(topic, Object.keys(COMMAND_HELP));
      const { text: errText, code } = formatCliError(
        new CliError(`Unknown help topic "${topic}".`, {
          hint: suggestion
            ? `Did you mean "umbra help ${suggestion}"? Run "umbra --help" to list all commands.`
            : `Valid commands: ${Object.keys(COMMAND_HELP).join(", ")}`,
          code: 2,
        }),
      );
      console.error(errText);
      process.exit(code);
    }
    console.log(text);
    return;
  }

  const options = argv.slice(1, argv.includes("--") ? argv.indexOf("--") : argv.length);
  const history = cmd === "search" && (options.includes("--history") || options.includes("--all"));
  if (history && options.includes("--history")) argv.splice(argv.indexOf("--history"),1);
  if (Object.hasOwn(commands, cmd) || cmd === "event" || (cmd === "search" && !history)) {
    if (options.includes("--help") || options.includes("-h")) return console.log(renderCommandHelp(cmd));
    const input = cmd === "event" && options.includes("--context") ? readFileSync(0,"utf8") : "";
    const result = coordinate(argv,process.cwd(),input);
    if (result.stdout) process.stdout.write(result.stdout);
    if (result.stderr) process.stderr.write(result.stderr);
    if (result.error) console.error("Umbra coordination unavailable", result.error.code);
    process.exitCode = result.status ?? 2;
    return;
  }

  if (cmd === "hook") {
    if (argv[1] === "--help" || argv[1] === "-h" || argv[2] === "--help" || argv[2] === "-h") {
      console.log(renderCommandHelp("hook"));
      return;
    }
    const harness = argv[1];
    const eventName = argv[2];
    handleHook(harness, eventName);
    return;
  }

  try {
    if (!COMMAND_HELP[cmd]) {
      const suggestion = suggestCommand(cmd, [...Object.keys(COMMAND_HELP), "help"]);
      throw new CliError(`Unknown command "${cmd}".`, {
        hint: suggestion
          ? `Did you mean "${suggestion}"? Run "umbra --help" to list all commands.`
          : `Valid commands: ${Object.keys(COMMAND_HELP).join(", ")}. Run "umbra --help" for usage.`,
        code: 2,
      });
    }

    const { positionals, flags } = parseFlags(argv.slice(1), cmd);
    if (flags.help) {
      console.log(renderCommandHelp(cmd));
      return;
    }

    switch (cmd) {
      case "audit": {
        if (positionals.length) throw new CliError(COMMAND_HELP.audit.usage);
        const script = fileURLToPath(new URL("./audit.py", import.meta.url));
        const args = flags.public ? [flags.public] : [];
        const result = spawnSync(PYTHON, ["-ISB",script,...args],
          {stdio:"inherit", env:{PATH:"/usr/bin:/bin"}, timeout:25000});
        process.exitCode = result.status ?? 2;
        return;
      }
      case "papers":
        shared(cmd, positionals, undefined, MEMORY_HOME);
        break;
      case "learn":
      case "recall":
      case "structure":
      case "verify": {
        const root = resolveExplicitRepo(flags);
        if (!root || (flags.repo && resolve(flags.repo) !== root)) throw new CliError("Choose an exact Git repository root.");
        const args = [...positionals];
        if (cmd === "structure") {
          if (args.length !== 2) throw new CliError(COMMAND_HELP.structure.usage, {code: 2});
          if (flags.path) args.push(flags.path);
        }
        if (cmd === "verify" && flags.stdin) args.push("--stdin");
        shared(cmd, args, root, MEMORY_HOME);
        break;
      }
      case "map":
      case "symbol": {
        const scope = flags.path ?? "";
        const query = positionals[0] ?? "";
        if (positionals.length !== (cmd === "symbol" ? 1 : 0) ||
            (cmd === "symbol" && !/^[A-Za-z_]\w{0,99}$/.test(query)) ||
            typeof scope !== "string" || !/^[\w+@() ./-]{0,160}$/.test(scope) ||
            scope.startsWith("/") || scope.split("/").some(p => p.startsWith(".")))
          throw new CliError(COMMAND_HELP[cmd].usage, { code: 2 });
        const limit = parseIntFlag(flags, "limit", 16, { min: 1, max: 25 });
        const root = resolveExplicitRepo(flags);
        if (!root || (flags.repo && resolve(flags.repo) !== root))
          throw new CliError("Choose the exact Git repository root.");
        const helper = fileURLToPath(new URL("./navigation.py", import.meta.url));
        const raw = execFileSync(PYTHON, ["-I", "-B", helper, cmd, query, String(limit), scope], {
          cwd: root, encoding: "utf8", timeout: 8000,
          env: { PATH: TOOL_PATH, GIT_OPTIONAL_LOCKS: "0",
            GIT_CONFIG_NOSYSTEM: "1", GIT_CONFIG_GLOBAL: "/dev/null", GIT_TERMINAL_PROMPT: "0" },
        });
        console.log(JSON.stringify(JSON.parse(raw), null, flags.json ? 0 : 2));
        break;
      }
      case "lessons": {
        if ((flags.personal && flags.repo) || positionals.length > 1)
          throw new CliError(COMMAND_HELP.lessons.usage, { code: 2 });
        const scope = flags.personal ? "hermes-personal" : resolveExplicitRepo(flags);
        if (!scope) throw new CliError("Choose a Git repository with --repo or use --personal.");
        const rows = readLessons(MEMORY_HOME, scope, positionals[0], parseIntFlag(flags, "limit", 10, { min: 1, max: 64 }));
        if (flags.json) console.log(JSON.stringify(rows));
        else for (const r of rows) console.log(singleLine(`${r.id} [${r.kind}] ${r.text}`, 400));
        break;
      }
      case "why":
        cmdWhy(positionals, flags);
        break;
      case "search":
        cmdSearch(positionals, flags);
        break;
      case "transcript":
        cmdTranscript(positionals, flags);
        break;
      case "checkpoints":
        cmdCheckpoints(flags);
        break;
      case "diff-turn":
        cmdDiffTurn(positionals, flags);
        break;
      case "rewind":
        cmdRewind(positionals, flags);
        break;
      case "fork":
        cmdFork(positionals, flags);
        break;
      case "prune":
        cmdPrune(flags, positionals);
        break;
      case "sync":
        console.log(JSON.stringify(drainSpool()));
        break;
      case "stats":
        cmdStats(flags);
        break;
    }
  } catch (err) {
    const { text, code } = formatCliError(err);
    console.error(text);
    process.exit(code);
  }
}
