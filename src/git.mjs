import { randomUUID } from "node:crypto";
import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, realpathSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve } from "node:path";
import { appendSpool, updateState } from "./db.mjs";
import { makeHashId, scrubSecrets, singleLine } from "./redact.mjs";

import { tool } from "./runtime.mjs";

export const GIT_BIN = existsSync("/usr/bin/git") ? "/usr/bin/git" : tool("git");

export function execGit(args, { cwd, env, allowFailure = false } = {}) {
  try {
    return execFileSync(GIT_BIN, args, {
      cwd,
      env: env ? { ...process.env, ...env } : process.env,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      maxBuffer: 10 * 1024 * 1024,
    });
  } catch (err) {
    if (allowFailure) return null;
    throw err;
  }
}

export function getRepoRoot(startDir) {
  const dir = startDir && existsSync(startDir) ? startDir : process.cwd();
  const rootRaw = execGit(["rev-parse", "--show-toplevel"], { cwd: dir, allowFailure: true });
  return rootRaw?.trim() || null;
}

export function getCanonicalRepoRoot(startDir) {
  const dir = startDir && existsSync(startDir) ? startDir : process.cwd();
  const raw = execGit(
    ["rev-parse", "--path-format=absolute", "--show-toplevel", "--git-dir", "--git-common-dir"],
    { cwd: dir, allowFailure: true },
  );
  if (!raw) return null;
  const [top, gitDir, commonDir] = raw.trimEnd().split("\n");
  if (!top || !gitDir || !commonDir) return null;
  const canon = (p) => (existsSync(p) ? realpathSync(p) : resolve(p));
  const topCanon = canon(top);
  const gitCanon = canon(gitDir);
  const commonCanon = canon(commonDir);
  if (gitCanon === commonCanon) return topCanon;
  if (basename(commonCanon) === ".git") {
    const parent = dirname(commonCanon);
    if (parent !== commonCanon) return parent;
  }
  return topCanon;
}

export function getRepoInfo(startDir) {
  const checkoutRoot = getRepoRoot(startDir);
  if (!checkoutRoot) return null;
  const repoRoot = getCanonicalRepoRoot(checkoutRoot) || checkoutRoot;
  const head = (execGit(["rev-parse", "--verify", "HEAD"], { cwd: checkoutRoot, allowFailure: true }) || "").trim();
  const branch = (execGit(["rev-parse", "--abbrev-ref", "HEAD"], { cwd: checkoutRoot, allowFailure: true }) || "").trim();
  return { checkoutRoot, repoRoot, repoName: basename(repoRoot), head, branch };
}

export function toRepoRelative(repoRoot, rawPath) {
  if (!rawPath) return null;
  const canonicalRoot = existsSync(repoRoot) ? realpathSync(repoRoot) : resolve(repoRoot);
  let resolved = isAbsolute(rawPath) ? resolve(rawPath) : resolve(canonicalRoot, rawPath);
  if (existsSync(resolved)) {
    resolved = realpathSync(resolved);
  } else if (existsSync(dirname(resolved))) {
    resolved = join(realpathSync(dirname(resolved)), basename(resolved));
  }
  const rel = relative(canonicalRoot, resolved);
  if (!rel || rel.startsWith("..") || isAbsolute(rel)) return null;
  return rel.replace(/\\/g, "/");
}

export function getHunkHeaders(repoRoot, relPath) {
  const diff = execGit(["diff", "-U0", "--", relPath], { cwd: repoRoot, allowFailure: true });
  if (!diff) return "";
  const hunks = diff
    .split("\n")
    .filter((l) => l.startsWith("@@"))
    .map((l) => l.trim());
  const joined = hunks.join(" | ");
  return scrubSecrets(joined.length > 300 ? `${joined.slice(0, 299)}…` : joined);
}

/** Snapshot tracked and unignored working-tree files using a temporary GIT_INDEX_FILE. */
export function buildWorkingTreeSha(repoRoot) {
  const tmpDir = mkdtempSync(join(tmpdir(), "umbra-idx-"));
  const indexPath = join(tmpDir, "index");
  try {
    const env = { GIT_INDEX_FILE: indexPath };
    execGit(["read-tree", "HEAD"], { cwd: repoRoot, env });
    execGit(["add", "-A"], { cwd: repoRoot, env });
    return execGit(["write-tree"], { cwd: repoRoot, env }).trim();
  } finally {
    rmSync(tmpDir, { recursive: true, force: true });
  }
}

// Git paths may contain tabs, newlines and leading or trailing spaces.
// For restore, turn renames into distinct additions and deletions.
export function changedPaths(repoRoot, from, to, additionsOnly = false) {
  const options = additionsOnly ? ["--no-renames", "--diff-filter=A"] : [];
  // Old checkpoint trees may have been pruned. Restore must never ignore a failed diff.
  const raw = execGit(["diff", "--name-only", "-z", ...options, from, to, "--"],
    {cwd: repoRoot, allowFailure: !additionsOnly});
  if (raw === null) return [];
  if (additionsOnly && raw.includes("\ufffd")) throw new Error("Cannot safely decode a path for rewind.");
  return raw.split("\0").filter(Boolean);
}

// Git objects and refs can travel separately from the private history database.
// Keep caller-provided labels, legacy refs and account identity out of both.
export function writeSnapshot(cwd, tree, parent, safety = false) {
  const ref = "refs/umbra/" + (safety ? "safety/" : "checkpoint/") + randomUUID();
  const message = safety ? "Umbra safety snapshot" : "Umbra checkpoint";
  const env = {
    GIT_AUTHOR_NAME: "Umbra", GIT_AUTHOR_EMAIL: "snapshot@umbra.invalid",
    GIT_COMMITTER_NAME: "Umbra", GIT_COMMITTER_EMAIL: "snapshot@umbra.invalid",
  };
  const sha = execGit(["commit-tree", tree, "-p", parent, "-m", message], {cwd, env}).trim();
  // Create only. A collision must never replace another recovery point.
  execGit(["update-ref", ref, sha, ""], {cwd, env});
  return {ref, sha};
}

/** Create a shadow Git turn checkpoint under refs/umbra/... when tree state changes. */
export function captureCheckpoint({ info, harness, sessionId, promptExcerpt, transcriptPath }) {
  if (!info || !info.head) return null;

  const checkoutRoot = info.checkoutRoot || info.repoRoot;
  const treeSha = buildWorkingTreeSha(checkoutRoot);
  return updateState(state => saveCheckpoint(state, info, treeSha, harness, sessionId, promptExcerpt, transcriptPath));
}

function saveCheckpoint(state, info, treeSha, harness, sessionId, promptExcerpt, transcriptPath) {
  state.checkpoints = state.checkpoints || {};
  const checkoutRoot = info.checkoutRoot || info.repoRoot;
  const cpKey = `${harness}:${sessionId}:${checkoutRoot}`;
  const prev = state.checkpoints[cpKey] || null;

  if (prev?.treeSha === treeSha) return null;
  const turnNum = prev ? prev.turnNum + 1 : 0;
  const changedFiles = changedPaths(checkoutRoot, prev?.treeSha || info.head, treeSha);

  const {ref:gitRef, sha:commitSha} = writeSnapshot(checkoutRoot, treeSha, info.head);
  const cleanPrompt = scrubSecrets(singleLine(promptExcerpt || "", 240));
  const createdAt = new Date().toISOString();
  // Identical trees and parents can share a commit across checkouts in one second.
  const id = makeHashId(gitRef);

  appendSpool([{
    type: "checkpoint",
    id,
    harness,
    repo_root: info.repoRoot,
    repo_name: info.repoName,
    session_id: sessionId,
    turn_num: turnNum,
    git_ref: gitRef,
    tree_sha: treeSha,
    commit_sha: commitSha,
    base_head: info.head,
    git_branch: info.branch,
    changed_files: changedFiles.join(", "),
    prompt_excerpt: cleanPrompt,
    transcript_path: transcriptPath || "",
    created_at: createdAt,
  }]);

  state.checkpoints[cpKey] = {
    turnNum,
    treeSha,
    commitSha,
    gitRef,
    repoRoot: info.repoRoot,
    updatedAt: createdAt,
  };

  return { gitRef, treeSha, commitSha, turnNum, changedFiles, info };
}
