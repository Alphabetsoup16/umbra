import { PYTHON } from "./runtime.mjs";
import { execFileSync } from "node:child_process";
import {
  appendFileSync, closeSync, constants, openSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  renameSync,
  rmSync,
  statSync, lstatSync,
  unlinkSync,
  writeFileSync,
} from "node:fs";
import { homedir } from "node:os";
import { join, resolve } from "node:path";

const HOME = homedir();
export const MEMORY_HOME = process.env.UMBRA_HOME
  ? resolve(process.env.UMBRA_HOME)
  : process.env.AGENT_MEMORY_HOME
    ? resolve(process.env.AGENT_MEMORY_HOME)
    : join(HOME, ".local", "share", "umbra");
export const DB_PATH = join(MEMORY_HOME, "history", "state.sqlite");
export const SPOOL_PATH = join(MEMORY_HOME, "spool.jsonl");
export const STATE_PATH = join(MEMORY_HOME, "session-state.json");
export const ERROR_LOG_PATH = join(MEMORY_HOME, "hook-errors.log");



export function ensureMemoryHome() {
  mkdirSync(MEMORY_HOME, { recursive: true, mode: 0o700 });
}

export function sqlQuote(value) {
  return `'${String(value ?? "").replace(/'/g, "''")}'`;
}

// Compatibility reader for the Node entry point. Rust uses the same schema.
function history(readOnly = false) {
  ensureMemoryHome();
  const dir = join(MEMORY_HOME, "history");
  mkdirSync(dir, {mode: 0o700, recursive:true});
  for (const [path, mask] of [[MEMORY_HOME,0o022],[dir,0o077]]) {
    const m = lstatSync(path);
    if (!m.isDirectory() || m.uid !== process.getuid() || m.mode & mask) throw Error("Unsafe history directory");
  }
  if (!readOnly) closeSync(openSync(DB_PATH, constants.O_CREAT | constants.O_RDWR | constants.O_NOFOLLOW | constants.O_NONBLOCK, 0o600));
  const m = lstatSync(DB_PATH);
  if (!m.isFile() || m.uid !== process.getuid() || m.mode & 0o077 || m.nlink !== 1) throw Error("Unsafe history file");
  const {DatabaseSync} = process.getBuiltinModule("node:sqlite");
  const db = new DatabaseSync(DB_PATH, {readOnly});
  try {
    db.exec("PRAGMA trusted_schema=OFF; PRAGMA busy_timeout=5000; PRAGMA temp_store=MEMORY");
    const version = db.prepare("PRAGMA user_version").get().user_version;
    if (version === 0 && !readOnly) {
      const schema = JSON.parse(readFileSync(new URL("./schema.json",import.meta.url), "utf8"));
      db.exec("BEGIN IMMEDIATE;"+schema.history.join(";")+";COMMIT");
    } else if (version !== 1) throw Error("Unsupported history schema");
    return db;
  } catch (error) {
    db.close();
    throw error;
  }
}

export function historyQuery(sql, {readonly = false} = {}) {
  const db = history(readonly);
  try { return db.prepare(sql).all(); }
  finally { db.close(); }
}

export function pruneMissingHistory(isMissingDir, apply) {
  const db = history(false);
  try {
    db.exec(apply ? "BEGIN IMMEDIATE" : "BEGIN");
    const rows = db.prepare(`SELECT repo_root, sum(edits) AS edits, sum(points) AS points FROM (
          SELECT repo_root, count(*) AS edits, 0 AS points FROM edit_provenance GROUP BY repo_root
          UNION ALL
          SELECT repo_root, 0, count(*) FROM turn_checkpoints GROUP BY repo_root
        ) GROUP BY repo_root ORDER BY repo_root`).all();
    const missing = rows.filter(row => isMissingDir(row.repo_root));
    if (apply) {
      const edits = db.prepare("DELETE FROM edit_provenance WHERE repo_root = ?");
      const points = db.prepare("DELETE FROM turn_checkpoints WHERE repo_root = ?");
      for (const {repo_root} of missing) {
        edits.run(repo_root);
        points.run(repo_root);
      }
    }
    db.exec("COMMIT");
    return missing;
  } finally {
    db.close();
  }
}

export function readState() {
  if (!existsSync(STATE_PATH)) return { sessions: {} };
  const data = JSON.parse(readFileSync(STATE_PATH, "utf8"));
  if (!data?.sessions || typeof data.sessions !== "object" || Array.isArray(data.sessions)) {
    throw new Error("Invalid Umbra session state. Preserving the original file.");
  }
  return data;
}

// flock belongs to the open file description shared with the Python child.
// Synchronous only. Closing the last descriptor releases it even after a crash.
const held = new Set();
function locked(name, fn) {
  if (held.has(name)) return fn();
  ensureMemoryHome();
  const fd = openSync(join(MEMORY_HOME, "." + name + ".flock"),
    constants.O_CREAT | constants.O_RDWR | constants.O_NOFOLLOW, 0o600);
  try {
    execFileSync(PYTHON, ["-ISB", "-c", "import fcntl; fcntl.flock(3, fcntl.LOCK_EX)"],
      { stdio: ["ignore", "ignore", "pipe", fd], timeout: 5000 });
    held.add(name);
    return fn();
  } finally {
    held.delete(name);
    closeSync(fd);
  }
}

export function updateState(change) {
  return locked("history", () => {
    const state = readState();
    const result = change(state);
    if (result === null) return null;
    const tmp = STATE_PATH + "." + process.pid + "." + Date.now() + ".tmp";
    try {
      writeFileSync(tmp, JSON.stringify(state), { mode: 0o600, flag: "wx" });
      renameSync(tmp, STATE_PATH);
    } finally {
      rmSync(tmp, { force: true });
    }
    return result;
  });
}

export function appendSpool(events) {
  if (!events.length) return;
  const lines = events.map(event => JSON.stringify(event)).join("\n");
  locked("history", () => appendFileSync(SPOOL_PATH, lines + "\n", { mode: 0o600 }));
}

export function drainSpool() {
  return locked("ingest", () => {
    locked("history", () => {
      if (!existsSync(SPOOL_PATH) || !statSync(SPOOL_PATH).size) return;
      let seq = Date.now();
      let rotated;
      do {
        rotated = join(MEMORY_HOME, `spool.${process.pid}.${seq++}.jsonl`);
      } while (existsSync(rotated));
      renameSync(SPOOL_PATH, rotated);
    });
    const batchFiles = readdirSync(MEMORY_HOME)
      .filter((name) => /^spool\.\d+\.\d+\.jsonl$/.test(name))
      .sort()
      .map((name) => join(MEMORY_HOME, name));

    let drained = 0;
    const db = history();
    try {
      const tables = new Map();
      for (const [kind, name] of [["provenance", "edit_provenance"], ["checkpoint", "turn_checkpoints"]]) {
        const columns = db.prepare("PRAGMA table_info("+name+")").all().map(row => row.name);
        const insert = db.prepare("INSERT INTO "+name+" VALUES("+columns.map(()=>"?").join(",")+") ON CONFLICT(id) DO NOTHING");
        const lookup = db.prepare("SELECT * FROM "+name+" WHERE id=?");
        tables.set(kind, {columns, insert, lookup});
      }
      for (const file of batchFiles) {
        const meta = lstatSync(file);
        if (!meta.isFile() || meta.nlink !== 1 || meta.uid !== process.getuid()) throw Error("Unsafe spool");
        let damaged = false;
        db.exec("BEGIN IMMEDIATE");
        for (const raw of readFileSync(file, "utf8").split("\n")) {
          if (!raw.trim()) continue;
          let ev;
          try { ev = JSON.parse(raw); } catch { damaged = true; continue; }
          const table = tables.get(ev?.type);
          if (!table || !ev.id || !ev.created_at) { damaged = true; continue; }
          const values = table.columns.map(k => ev[k] ?? (k === "step_idx" ? -1 : k === "turn_num" ? 0 : ""));
          if (!table.insert.run(...values).changes) {
            const row = table.lookup.get(ev.id);
            if (table.columns.some((k,i) => row[k] !== values[i])) throw Error("Conflicting history ID. Batch retained.");
          }
          drained++;
        }
        db.exec("COMMIT");
        if (damaged) {
          renameSync(file, file + ".damaged");
          logHookError("history", "sync", "Invalid JSON preserved in " + file + ".damaged");
        } else unlinkSync(file);
      }
    } finally { db.close(); }
    return {drained};
  });
}

export function logHookError(harness, eventName, err) {
  try {
    ensureMemoryHome();
    const msg = `[${new Date().toISOString()}] ${harness}:${eventName}: ${err?.stack || err}\n`;
    appendFileSync(ERROR_LOG_PATH, msg, { mode: 0o600 });
  } catch {
    // never throw from error logger
  }
}
