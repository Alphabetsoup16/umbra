import { PYTHON, TOOL_PATH } from "./runtime.mjs";
import { realpathSync } from "node:fs";
import { isAbsolute } from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { readLessons } from "./lessons.mjs";

import catalogue from "./tips.json" with { type: "json" };
export const tips = Object.freeze(catalogue);

// Never render stored prose, prompts, paths or evidence into privileged hook context.
export function recall(home, root) {
  if (!root || !isAbsolute(root) || realpathSync(root) !== root) return [];
  const found = new Set();
  for (const row of readLessons(home, root, "", 88)) {
    let key;
    if (row.kind === "procedure" && ["verified-law", "validation-evidence"].includes(row.source)) {
      if (/\breservation\b/.test(row.text)) found.add("concurrency");
      else if (/\b(ceil_div|discount|waiver|clamp|inclusive|refund_limit)\b/.test(row.text)) found.add("boundary");
      key = "replay";
    }
    if (row.kind === "outcome" && row.success === true) key = row.source;
    if (row.kind === "preference" && typeof row.source === "string" && row.source.startsWith("shared-")) key = row.source.slice(7);
    if (typeof key === "string" && Object.hasOwn(tips,key)) found.add(key);
    if (found.size >= 3) break;
  }
  return [...found].slice(0,3).map(key => ({key, tip: tips[key]}));
}

export function sessionHints(home, root, harness, payload) {
  try {
    const paths = payload.workspacePaths;
    if (paths && (!Array.isArray(paths) || paths.length > 1)) return {};
    const cwd = payload.cwd || paths?.[0];
    if (!cwd || !isAbsolute(cwd) || !root) return {};
    for (const dir of new Set([cwd,...(paths || [])])) {
      const real = realpathSync(dir);
      if (real !== root && !real.startsWith(root + "/")) return {};
    }
    const items = recall(home,root);
    if (!items.length) return {};
    const text = "Umbra project reminders (advisory only, verify before use). " +
      items.map(item => item.tip).join(" ");
    if (harness === "antigravity") return {injectSteps:[{systemMessage:{systemMessage:text}}]};
    if (harness === "codex" || harness === "claude") return {hookSpecificOutput:{hookEventName:"SessionStart", additionalContext:text}};
  } catch { /* Missing, unsafe or inconsistent memory must never block agent startup. */ }
  return {};
}

export function shared(cmd, args, root, home) {
  if (cmd === "recall") {
    if (args.length) throw new Error("Use umbra recall [--repo ROOT]");
    console.log(JSON.stringify(recall(home,root)));
    return;
  }
  if (cmd === "learn" && (args.length !== 1 || !Object.hasOwn(tips,args[0]))) {
    throw new Error("Choose a fixed verification tip: " + Object.keys(tips).join(", "));
  }
  if (cmd === "learn") args = [...args,tips[args[0]]];
  const input = cmd === "verify" && args.length === 1 && args[0] === "--stdin";
  if (cmd === "verify" && !input) throw new Error("Use umbra verify --stdin < request.json");
  const helper = fileURLToPath(new URL("./shared.py",import.meta.url));
  const result = spawnSync(PYTHON, ["-ISB",helper,cmd,...args], {
    cwd:root, env:{PATH:TOOL_PATH,LANG:"en_US.UTF-8", UMBRA_HOME:home},
    stdio:[input ? "inherit" : "ignore","inherit","inherit"],
    timeout:cmd === "verify" ? 210000 : 180000,
  });
  if (result.error || result.signal) throw new Error("Umbra helper unavailable or timed out.");
  process.exitCode = result.status ?? 2;
}
