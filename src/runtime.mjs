import {accessSync, constants, statSync} from "node:fs";

// A hook may inherit the project's PATH. Use only fixed installation roots.
export const TOOL_PATH = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";
export function tool(name) {
  if (!/^[a-z][a-z0-9]*$/.test(name)) throw Error("Invalid tool name");
  for (const dir of TOOL_PATH.split(":")) {
    const file = dir + "/" + name;
    try {
      accessSync(file,constants.X_OK);
      if (statSync(file).isFile()) return file;
    } catch { /* Try the next trusted location. */ }
  }
  return "/usr/bin/" + name; // absolute missing path fails closed at point of use
}
export const PYTHON = tool("python3");
