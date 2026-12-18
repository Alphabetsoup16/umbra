import { createHash } from "node:crypto";
import { basename } from "node:path";

import patterns from "./secrets.json" with { type: "json" };
export const SECRET_RULES = patterns.map(([pattern, flags]) => new RegExp(pattern, flags));

/** Scrub known token/credential patterns before writing text to disk or DB. */
export function scrubSecrets(text) {
  let out = String(text ?? "");
  for (const re of SECRET_RULES) {
    out = out.replace(re, (match, prefix) => {
      if (prefix && re.source.includes("API_KEY|SECRET")) {
        return `${prefix}[REDACTED]`;
      }
      if (/^postgres/i.test(match)) {
        return match.replace(/:[^:@]+@/, ":[REDACTED]@");
      }
      if (/^Bearer\s+/i.test(match)) {
        return "Bearer [REDACTED]";
      }
      return "[REDACTED]";
    });
  }
  return out;
}

/** Return true for secret-bearing files that must never be recorded in provenance. */
export function isSensitiveFile(filePath) {
  const norm = String(filePath || "").replace(/\\/g, "/");
  const base = basename(norm).toLowerCase();
  if (base === ".env" || base.startsWith(".env.")) return true;
  if (base.endsWith(".pem") || base.endsWith(".key") || base.endsWith(".crt")) return true;
  if (base === "auth.json" || base === "mcp_config.json") return true;
  if (base.includes("credentials")) return true;
  return false;
}

export function singleLine(value, maxLen = 140) {
  const clean = String(value ?? "").replace(/\s+/g, " ").trim();
  if (clean.length <= maxLen) return clean;
  return `${clean.slice(0, maxLen - 1)}…`;
}

export function makeHashId(...parts) {
  return createHash("sha256").update(parts.join("\0")).digest("hex").slice(0, 24);
}
