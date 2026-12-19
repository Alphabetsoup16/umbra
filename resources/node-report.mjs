// Consume structured node:test events. Never parse output printed by test code.
import {relative} from "node:path";
export default async function* report(events) {
  const failures = [];
  const files = new Set();
  for await (const {type,data} of events) {
    if (type === "test:fail" && data.file && failures.length < 5)
      failures.push([relative(process.cwd(),data.file),data.line]);
    if (type !== "test:summary") continue;
    if (data.file) {
      files.add(data.file);
    } else {
      yield JSON.stringify({failures, files:files.size, success:data.success, ...data.counts}) + "\n";
    }
  }
}
