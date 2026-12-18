import test from "node:test";
import {execFileSync} from "node:child_process";
import {fileURLToPath} from "node:url";

test("offline inventory and exact archive advisory policy", () => {
  execFileSync("python3", ["-ISB", "test/test_audit.py"], {
    cwd: fileURLToPath(new URL("../", import.meta.url))
  });
});
