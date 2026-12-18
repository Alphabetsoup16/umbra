import help from "./help.json" with { type: "json" };
import { createRequire } from "node:module";
export const VERSION = createRequire(import.meta.url)("../package.json").version;

export class CliError extends Error {
  constructor(message, { hint = "", usage = "", code = 1 } = {}) {
    super(message);
    this.name = "CliError";
    this.hint = hint;
    this.usage = usage;
    this.code = code;
  }
}

export function levenshtein(a, b) {
  const m = a.length;
  const n = b.length;
  const dp = Array.from({ length: m + 1 }, () => new Array(n + 1).fill(0));
  for (let i = 0; i <= m; i++) dp[i][0] = i;
  for (let j = 0; j <= n; j++) dp[0][j] = j;
  for (let i = 1; i <= m; i++) {
    for (let j = 1; j <= n; j++) {
      const cost = a[i - 1] === b[j - 1] ? 0 : 1;
      dp[i][j] = Math.min(dp[i - 1][j] + 1, dp[i][j - 1] + 1, dp[i - 1][j - 1] + cost);
    }
  }
  return dp[m][n];
}

export function suggestCommand(input, candidates) {
  let best = null;
  let bestDist = Infinity;
  for (const c of candidates) {
    if (c.startsWith(input) || input.startsWith(c)) return c;
    const d = levenshtein(input, c);
    if (d < bestDist) {
      bestDist = d;
      best = c;
    }
  }
  return bestDist <= 3 ? best : null;
}

export const COMMAND_HELP = help.commands;

export function renderTopHelp() {
  return help.top.map(line => typeof line === "string"
    ? line.replace("{version}", VERSION)
    : "  " + line.command.padEnd(16) + COMMAND_HELP[line.command].summary).join("\n");
}

export function renderCommandHelp(cmd) {
  const spec = COMMAND_HELP[cmd];
  if (!spec) return null;
  const lines = [`umbra ${cmd} — ${spec.summary}`, "", "Usage:", `  ${spec.usage}`];
  if (spec.details?.length) {
    lines.push("", ...spec.details);
  }
  return lines.join("\n");
}

export function formatCliError(err) {
  if (err instanceof CliError) {
    const parts = [`Error: ${err.message}`];
    if (err.usage) parts.push(`Usage: ${err.usage}`);
    if (err.hint) parts.push(`Hint: ${err.hint}`);
    return { text: parts.join("\n"), code: err.code };
  }
  const msg = err?.stderr ? String(err.stderr).trim() || err.message : err?.message || String(err);
  if (process.env.UMBRA_DEBUG === "1" && err?.stack) {
    return { text: `Error: ${msg}\n${err.stack}`, code: 1 };
  }
  return {
    text: `Error: ${msg}\nHint: Re-run with UMBRA_DEBUG=1 for a stack trace, or "umbra --help" for usage.`,
    code: 1,
  };
}

export function parseFlags(argv, cmd) {
  const spec = COMMAND_HELP[cmd] || { boolFlags: ["help"], valueFlags: [] };
  const allowedBool = new Set(spec.boolFlags || ["help"]);
  const allowedVal = new Set(spec.valueFlags || []);
  const positionals = [];
  const flags = {};
  let stopParsing = false;

  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (stopParsing) {
      positionals.push(arg);
      continue;
    }
    if (arg === "--") {
      stopParsing = true;
      continue;
    }
    if (arg === "-h" || arg === "--help") {
      flags.help = true;
      continue;
    }
    if (arg.startsWith("--")) {
      const eqIdx = arg.indexOf("=");
      const key = eqIdx === -1 ? arg.slice(2) : arg.slice(2, eqIdx);
      const inlineVal = eqIdx === -1 ? undefined : arg.slice(eqIdx + 1);

      if (allowedBool.has(key)) {
        if (inlineVal !== undefined) {
          throw new CliError(`Flag --${key} does not take a value.`, {
            usage: spec.usage,
            hint: `Remove "=..." or run "umbra ${cmd} --help".`,
            code: 2,
          });
        }
        flags[key] = true;
        continue;
      }

      if (allowedVal.has(key)) {
        if (inlineVal !== undefined) {
          if (inlineVal === "") {
            throw new CliError(`Flag --${key} requires a non-empty value.`, {
              usage: spec.usage,
              code: 2,
            });
          }
          flags[key] = inlineVal;
        } else {
          const next = argv[i + 1];
          if (!next || next === "--" || (next.startsWith("--") && next.length > 2) || next === "-h") {
            throw new CliError(`Flag --${key} requires a value.`, {
              usage: spec.usage,
              hint: `Example: --${key} <value>`,
              code: 2,
            });
          }
          flags[key] = next;
          i += 1;
        }
        continue;
      }

      const validList = [
        ...[...allowedVal].map((f) => `--${f} <value>`),
        ...[...allowedBool].filter((f) => f !== "help").map((f) => `--${f}`),
        "--help",
      ].join(", ");
      throw new CliError(`Unknown flag "--${key}" for command "${cmd}".`, {
        usage: spec.usage,
        hint: `Allowed flags: ${validList}`,
        code: 2,
      });
    }

    if (arg.startsWith("-") && arg.length > 1) {
      throw new CliError(`Unknown short flag "${arg}" for command "${cmd}".`, {
        usage: spec.usage,
        hint: `Run "umbra ${cmd} --help" to see valid options.`,
        code: 2,
      });
    }

    positionals.push(arg);
  }
  return { positionals, flags };
}

export function parseIntFlag(flags, name, defaultVal, { min = 0, max = 10000 } = {}) {
  if (flags[name] === undefined) return defaultVal;
  const raw = String(flags[name]).trim();
  if (!/^-?\d+$/.test(raw)) {
    throw new CliError(`Invalid integer for --${name}: "${flags[name]}".`, {
      hint: `Pass a whole number between ${min} and ${max} (e.g., --${name} ${defaultVal}).`,
      code: 2,
    });
  }
  const num = Number(raw);
  if (!Number.isSafeInteger(num) || num < min || num > max) {
    throw new CliError(`Out-of-range value for --${name}: ${num} (must be between ${min} and ${max}).`, {
      code: 2,
    });
  }
  return num;
}
