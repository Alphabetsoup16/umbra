import { chmodSync, lstatSync, mkdirSync, readFileSync, readlinkSync, renameSync,
  rmSync, symlinkSync, writeFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { homedir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../", import.meta.url));
const home = homedir();
const bin = join(home, ".local/bin/umbra");
const entry = join(root, "bin/umbra.mjs");
const plugin = join(home, ".gemini/config/plugins/umbra");
const codex = join(home, ".codex");
const claude = join(home, ".claude");
const clients = new Map([[codex,"Codex"], [join(home, ".gemini/config"),"Antigravity"], [claude,"Claude Code"]]);
const backup = join(home, ".local/share/umbra/installation.json");
const source = name => readFileSync(join(root, "integrations", name), "utf8");
const quote = s => /^[a-zA-Z0-9_./-]+$/.test(s) ? s : "'" + s.replaceAll("'", "'\\''") + "'";
const digest = state => createHash("sha256").update(JSON.stringify(state)).digest("hex");
const marker = "# Umbra local launcher";
const skill = source("skills/umbra/SKILL.md");

function snapshot(file) {
  const stat = lstatSync(file, { throwIfNoEntry: false });
  if (!stat) return null;
  if (file === bin && stat.isSymbolicLink() && readlinkSync(file) === entry) return { link: entry };
  if (!stat.isFile()) throw Error("Expected a regular file at " + file);
  const bytes = readFileSync(file);
  const text = bytes.toString("utf8");
  if (!Buffer.from(text).equals(bytes)) throw Error("Expected UTF-8 at " + file);
  return { text, mode: stat.mode & 0o777 };
}

function restore(file, state) {
  if (!state) return rmSync(file, { force: true });
  mkdirSync(dirname(file), { recursive: true, mode: 0o700 });
  const tmp = file + "." + process.pid + ".tmp";
  if (state.link) symlinkSync(state.link, tmp);
  else writeFileSync(tmp, state.text, { flag: "wx", mode: 0o600 });
  try {
    if (!state.link) chmodSync(tmp, state.mode);
    renameSync(tmp, file);
  } finally {
    rmSync(tmp, { force: true });
  }
}

function merge(text, host, key) {
  const config = JSON.parse(text ?? "{}");
  const object = v => v && typeof v === "object" && !Array.isArray(v);
  if (!object(config) || (key in config && !object(config[key]))) throw Error("Invalid " + host + " configuration");
  const hooks = config[key] ??= {};
  const template = JSON.parse(source(host + "/hooks.json"), (_, value) =>
    typeof value === "string" ? value.replace("{{UMBRA_BIN}}", () => quote(bin)) : value);
  let changed = false;
  for (const [event, groups] of Object.entries(template[key])) {
    if (!(event in hooks)) hooks[event] = [];
    const existing = hooks[event];
    if (!Array.isArray(existing)) throw Error("Invalid hook list for " + event);
    for (const group of groups) {
      const cmd = (group.hooks ?? [group])[0].command;
      const prior = existing.find(item => (item.hooks ?? [item]).some(h => h.command === cmd));
      if (prior) {
        // Upgrade only the original standalone Umbra matcher, never a shared group.
        const legacy = {
          codex: "apply_patch|Write|Edit|write_file|edit_file|create_file|Bash|shell",
          antigravity: "edit_file|write_file|replace_file_content|write_to_file|multi_replace_file_content|read_file|view_file|view_code_item|grep_search|find_by_name|run_command",
        }[host];
        if (legacy && event === "PostToolUse" && prior.hooks?.length === 1 && prior.matcher === legacy) {
          prior.matcher = group.matcher;
          changed = true;
        }
        continue;
      }
      existing.push(group);
      changed = true;
    }
  }
  return changed ? JSON.stringify(config, null, 2) + "\n" : text;
}

const native = join(home, ".local/lib/umbra/umbra-native");
const nativeMarker = "# Umbra native v1";
const options = process.argv.slice(2);

const targets = new Map([
  [bin, old => {
    if (old?.text != null && !old.text.startsWith("#!/bin/sh\n" + marker + "\n")) throw Error("Unrelated launcher at " + bin);
    const stat = lstatSync(native, { throwIfNoEntry: false });
    if (!stat) throw Error("Run python3 -IB scripts/native.py --install first");
    if (!stat.isFile() || stat.uid !== process.getuid() || (stat.mode & 0o122) !== 0o100)
      throw Error("Unexpected native executable");
    return "#!/bin/sh\n" + marker + "\n" + nativeMarker + "\n" + 'exec ' + quote(native) + ' "$@"\n';
  }],
  [join(claude, "settings.json"), old => merge(old?.text, "claude", "hooks")],
  [join(codex, "hooks.json"), old => merge(old?.text, "codex", "hooks")],
  [join(plugin, "hooks.json"), old => merge(old?.text, "antigravity", "umbra")],
  ...[["codex", codex], ["antigravity", plugin]].map(([host, dir]) =>
    [join(dir, "skills/umbra/SKILL.md"), () => skill.replaceAll("{{HOST}}", host)]),
  ...["README.md", "plugin.json"].map(name => [join(plugin, name), () => source("antigravity/" + name)]),
]);

function install(args) {
  if (args.some(a => !["--rollback", "--dry-run", "--native"].includes(a)) ||
      args.filter(a => a !== "--dry-run").length > 1) throw Error("Choose --native or --rollback with optional --dry-run");
  const rollback = args.includes("--rollback");
  const previous = snapshot(backup);
  const saved = previous ? JSON.parse(previous.text) : [];
  if (!Array.isArray(saved) || saved.some(row => !targets.has(row.file))) throw Error("Unexpected installation record");
  const hosts = [...clients.keys()].filter(dir => lstatSync(dir, { throwIfNoEntry: false })?.isDirectory());
  if (!rollback) {
    console.log("Local CLI + " + (hosts.map(dir => clients.get(dir)).join(" + ") || "no detected hosts"));
    if (hosts.length) console.log("Account-wide hooks can record prompt excerpts, paths and Git snapshots including untracked files. Predict stays silent. See docs/privacy.md.");
    if (args.includes("--dry-run")) console.log("Preview only. Review destinations before installing.");
  }
  const records = new Map(saved.map(record => [record.file, record]));
  const changes = [];
  if (rollback) {
    if (!previous) throw Error("No installation to roll back");
    for (const { file, before, hash } of saved) {
      const current = snapshot(file);
      if (digest(current) !== hash) throw Error("Changed since installation: " + file);
      changes.push({ file, before: current, after: before });
    }
  } else {
    for (const [file, render] of targets) {
      if (file !== bin && !hosts.some(dir => file.startsWith(dir + "/"))) continue;
      const before = snapshot(file);
      const after = { text: render(before), mode: file === bin ? 0o755 : before?.mode ?? 0o600 };
      if (digest(before) === digest(after)) continue;
      const old = records.get(file);
      if (old && old.hash !== digest(before)) {
        if (!args.includes("--dry-run")) throw Error("Changed since installation: " + file);
        console.log("Blocked until reviewed", file);
      }
      changes.push({ file, before, after });
    }
  }
  if (!changes.length) return console.log("Already current");
  for (const { file, after } of changes) console.log(after ? "Write" : "Remove", file);
  if (args.includes("--dry-run")) return;
  const applied = [];
  try {
    for (const change of changes) {
      if (digest(snapshot(change.file)) !== digest(change.before)) throw Error("File changed: " + change.file);
      restore(change.file, change.after);
      applied.push(change);
    }
    // A later host install must not orphan the original launcher backup.
    for (const {file, before, after} of changes) {
      const original = records.has(file) ? records.get(file).before : before;
      records.set(file, {file, before: original, hash: digest(after)});
    }
    restore(backup, rollback ? null : { text: JSON.stringify([...records.values()]), mode: 0o600 });
  } catch (err) {
    for (const { file, before, after } of applied.reverse()) {
      if (digest(snapshot(file)) === digest(after)) restore(file, before);
    }
    throw err;
  }
}

try { install(options); }
catch (err) { console.error(err.message); process.exitCode = 1; }
