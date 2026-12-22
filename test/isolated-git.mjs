// Test workers own their checkout. An inherited index or worktree can redirect
// even a seemingly harmless fixture commit into the developer's real project.
for (const name of Object.keys(process.env)) {
  if (name.startsWith("GIT_")) delete process.env[name];
}
process.env.GIT_CONFIG_NOSYSTEM = "1";
process.env.GIT_CONFIG_GLOBAL = "/dev/null";

// Native builds and scoped checks supply the exact executable under test.
import { isAbsolute } from "node:path";
export const cli = process.env.UMBRA_TEST_CLI;
if (!cli || !isAbsolute(cli)) {
  throw new Error("Run npm test or set UMBRA_TEST_CLI to the absolute candidate path");
}
export const PYTHON = "python3";
