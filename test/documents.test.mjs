import test from "node:test";
import {execFileSync} from "node:child_process";
import {fileURLToPath} from "node:url";

test("document cache, previews and passage search", () => {
  execFileSync("python3", ["-ISB", "test/test_documents.py"], {
    cwd: fileURLToPath(new URL("../", import.meta.url))
  });
});
