// Optional, aggregate-only pilot note. No uploads, identifiers, event rows or file writes.
import { execFileSync } from "node:child_process";
import { homedir } from "node:os";
import { join } from "node:path";

const cli = join(homedir(), ".local/lib/umbra/umbra-native");
const count = n => Number.isSafeInteger(n) && n >= 0 ? n : 0;
const percent = n => Number.isFinite(n) && n >= 0 && n <= 1 ? Math.round(n * 100) + "%" : "unknown";

try {
  const report = JSON.parse(execFileSync(cli, ["predict", "--readiness", "--json"],
    { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"], timeout: 15000 }));
  if (report.mode !== "shadow" || !report.by_host || report.window_days !== 7)
    throw Error();
  const lines = ["Umbra · 7 days · shadow · local only",
    `Eligible ${count(report.eligible_events)} · excluded ${count(report.excluded_events)}`];
  for (const host of ["codex", "antigravity", "claude", "hermes"]) {
    const data = report.by_host[host];
    if (!data) continue;
    const next = data.capabilities.next;
    const n = count(next.evaluated);
    const best = Math.max(...Object.values(next.baseline));
    lines.push(`${host} · events ${count(data.events)} · graded next actions ${n} · sessions ${count(next.sessions)}`,
      n ? `  Correct ${count(next.hits)}/${n} · strongest baseline ${percent(best)} · coverage ${percent(next.coverage)}`
        : "  Accuracy unmeasured");
  }
  lines.push("Descriptive only. Review before sharing. Nothing was sent.");
  console.log(lines.join("\n"));
} catch {
  console.error("No report. Run inside a Git project with available shadow data. No settings changed.");
  process.exitCode = 1;
}
