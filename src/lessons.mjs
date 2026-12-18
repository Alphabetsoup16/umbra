// Read only the selected scope. Avoid ingest locks and database startup for short notes.
import { createHash } from "node:crypto";
import { closeSync, constants, fstatSync, lstatSync, openSync, readFileSync } from "node:fs";
import { join } from "node:path";

export function readLessons(home, scope, query = "", limit = 10, now = Date.now()) {
  const key = createHash("sha256").update(scope).digest("hex").slice(0, 16);
  const dir = join(home, "lessons");
  const directory = lstatSync(dir, { throwIfNoEntry: false });
  if (!directory) return [];
  const uid = process.getuid();
  if (!directory.isDirectory() || directory.uid !== uid || (directory.mode & 0o022)) {
    throw new Error("Unsafe Umbra lesson directory.");
  }

  // Hermes atomically replaces files. Validate and read the same open descriptor.
  let fd, rows;
  try {
    fd = openSync(join(dir, key + ".json"), constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK);
    const meta = fstatSync(fd);
    if (!meta.isFile() || meta.size > 131072 || (meta.mode & 0o077) || meta.uid !== uid) {
      throw new Error("Unsafe Umbra lesson file.");
    }
    const raw = readFileSync(fd, "utf8");
    try {
      rows = JSON.parse(raw);
    } catch {
      // JSON.parse errors may include private text from the file.
      throw new Error("Invalid Umbra lesson file.");
    }
  } catch (error) {
    if (error.code === "ENOENT") return [];
    if (error.code === "ELOOP") throw new Error("Unsafe Umbra lesson file.");
    throw error;
  } finally {
    if (fd !== undefined) closeSync(fd);
  }
  if (!Array.isArray(rows) || rows.some(row => !row || typeof row !== "object" || Array.isArray(row))) {
    throw new Error("Invalid Umbra lesson file.");
  }
  const needle = query.toLowerCase();
  return rows.filter(row => Number.isInteger(row.saved) && row.saved <= now / 1000 &&
    now / 1000 - row.saved < 90 * 86400 && typeof row.text === "string" &&
    row.text.toLowerCase().includes(needle)).slice(0, limit);
}
