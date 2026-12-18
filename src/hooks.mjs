import { randomUUID } from "node:crypto";
import {codexThread,notify} from "./coord.mjs";
import { sessionHints } from "./shared.mjs";
import { existsSync, readFileSync, realpathSync, statSync } from "node:fs";
import { homedir } from "node:os";
import { basename, dirname, isAbsolute, resolve } from "node:path";
import { MEMORY_HOME, appendSpool, drainSpool, logHookError, readState, updateState } from "./db.mjs";
import { captureCheckpoint, getHunkHeaders, getRepoInfo, getRepoRoot, toRepoRelative } from "./git.mjs";
import { isSensitiveFile, makeHashId, scrubSecrets, singleLine } from "./redact.mjs";

export function extractPathsFromApplyPatch(patchText) {
  const paths = [];
  for (const line of String(patchText || "").split("\n")) {
    const m = line.match(/^\*\*\*\s+(?:(?:Update|Add|Delete)\s+File|Move to):\s+(.+)$/);
    if (m) paths.push(m[1].trim());
  }
  return paths;
}

export function extractEditedPaths(harness, payload) {
  const toolName =
    harness === "antigravity"
      ? payload?.toolCall?.name || ""
      : payload?.tool_name || "";
  const args =
    harness === "antigravity"
      ? payload?.toolCall?.args || {}
      : payload?.tool_input || {};

  if (harness === "antigravity" && (signalFor(harness,payload) || /^(?:run_command|view_|grep_search|find_by_name)/.test(toolName))) {
    return {toolName, paths: []};
  }
  if (harness==="claude") {
    const path = toolName==="NotebookEdit" ? args.notebook_path : args.file_path;
    return {toolName,paths:["Write","Edit","NotebookEdit"].includes(toolName) && typeof path==="string" && path ? [path] : []};
  }
  const candidates = [];
  if (typeof args === "string") {
    candidates.push(...extractPathsFromApplyPatch(args));
  } else if (args && typeof args === "object") {
    for (const key of ["Path", "TargetFile", "AbsolutePath", "file_path", "path", "target_file"]) {
      if (typeof args[key] === "string" && args[key].trim()) {
        candidates.push(args[key].trim());
      }
    }
    // Codex also uses "command" for Bash. Only parse it on actual patch events.
    if (harness === "codex" && toolName === "apply_patch" && typeof args.command === "string") {
      candidates.push(...extractPathsFromApplyPatch(args.command));
    }
    for (const key of ["patch", "input", "raw"]) {
      if (typeof args[key] === "string") {
        candidates.push(...extractPathsFromApplyPatch(args[key]));
      }
    }
  }
  return { toolName, paths: [...new Set(candidates)] };
}

export function readStdinSync() {
  try {
    const raw = readFileSync(0, "utf8").trim();
    return raw ? JSON.parse(raw) : {};
  } catch {
    return {};
  }
}

// Categorize only recognized operations. Never send the command, query or output.
function signalFor(host, payload) {
  const name = host === "antigravity" ? payload.toolCall?.name : payload.tool_name;
  if (["view_file","read_file","Read","view_code_item","view_file_outline","list_dir","list_directory","list_files"].includes(name)) return "inspect";
  if (["grep_search","find_by_name","search_file","search_files","search_text","find_files","Grep","Glob"].includes(name)) return "search";
  if (["shell","shell_command","exec_command","Bash","run_command"].includes(name)) return "shell";
}

function shellSignal(line) {
  if (/^(?:rg|grep|git grep|find|umbra (?:search|symbol|map))\s/.test(line)) return "search";
  if (/^(?:ls|cat|sed|head|tail|less|git (?:show|diff|status))(?:\s|$)/.test(line)) return "inspect";
  if (/^(?:cargo (?:test|nextest run)|npm (?:run )?test|go test|node --test|pytest|python3? -m (?:pytest|unittest))(?:\s|$)/.test(line)) return "attempt";
}

// Only a request that started outside Git can follow a read into a managed repo.
// Reuse Codex's existing excerpt. Antigravity supplies its own on the tool event.
// The marker adds no prompt, path or action history to session state.
function pendingOrigin(host, payload, cwd, actor) {
  if (host==="claude" || !actor || actor==="unknown-session" || process.env.UMBRA_PREDICT==="off" ||
      process.env.UMBRA_COORD==="off" || payload.workspacePaths?.length>1 ||
      (host==="codex" ? !payload.cwd : payload.workspacePaths?.length!==1 ||
       (payload.rootConversationId && payload.rootConversationId!==actor) ||
       (payload.cwd && payload.cwd!==payload.workspacePaths[0]))) return;
  return makeHashId(host,actor,cwd);
}

// Bind the complete, single-line input to this one-shot marker. Old markers,
// clipped excerpts and changed tool-time echoes cannot supply preference tags.
function readMarker(origin, input) {
  const id = randomUUID();
  const marker = {origin,id,at:Date.now()};
  if (typeof input==="string" && input.length<=240 && !/[\r\n]/.test(input)) {
    const clean = singleLine(input,240);
    if (clean && clean===scrubSecrets(clean)) marker.input = makeHashId(id,clean);
  }
  return marker;
}

function markAntigravity(payload,cwd,actor) {
  const origin = pendingOrigin("antigravity",payload,cwd,actor);
  if (!origin || typeof payload.lastUserInput!=="string" || !payload.lastUserInput.trim()) return;
  updateState(state=>{
    const session = state.sessions["antigravity:"+actor] ??= {};
    if (session.pendingRead || session.readConsumed) return null;
    const marker = readMarker(origin,payload.lastUserInput);
    marker.echo = makeHashId(marker.id,payload.lastUserInput);
    session.pendingRead = marker;
  });
}

function takeRequest(host, payload, cwd, actor, target) {
  if (!actor || actor==="unknown-session") return {};
  const key = host+":"+actor;
  const marker = readState().sessions[key]?.pendingRead;
  if (!marker) return {};
  return updateState(state=>{
    const session = state.sessions[key];
    if (session?.pendingRead?.id!==marker.id) return null;
    // An unambiguous preliminary read outside Git supplies no routing evidence.
    // Keep the original deadline. Ambiguous or invalid targets still consume it.
    const age = Date.now()-marker.at;
    const valid = age>=0 && age<=300000 &&
      marker.origin===pendingOrigin(host,payload,cwd,actor);
    if (valid && target?.outside) return null;
    delete session.pendingRead;
    if (host==="antigravity") session.readConsumed = true;
    if (!valid || !target?.root || target.root===cwd) return {};
    const prompt = host==="codex" ? session.lastPrompt : payload.lastUserInput;
    if (typeof prompt!=="string" || !prompt) return {};
    const linked = scrubSecrets(singleLine(prompt,240));
    const linkedComplete = prompt.length<=240 && !/[\r\n]/.test(prompt) &&
      marker.input===makeHashId(marker.id,linked);
    // Never use an unrelated tool-time echo as the original task.
    if (host==="antigravity" && marker.echo!==makeHashId(marker.id,prompt)) return {};
    return {linked,linkedAt:marker.at,linkedComplete};
  }) || {};
}

// Resolve only literal location hints. Do not execute a shell or interpret its output.
function observation(host, payload, cwd, signal) {
  let args = host==="antigravity" ? payload.toolCall?.args : payload.tool_input;
  args ??= {};
  if (host==="antigravity" && typeof args==="string") {
    try { args=JSON.parse(args); } catch { return; }
  }
  if (!args || typeof args!=="object" || Array.isArray(args)) return;
  let base = payload.workspacePaths?.length > 1 ? null : cwd;
  function absolute(path) {
    if (typeof path !== "string" || !path) return null;
    return isAbsolute(path) ? path : base && resolve(base,path);
  }
  const dirs = new Set([args.workdir,args.cwd,args.Cwd,args.workingDirectory,args.working_directory].filter(v=>v!==undefined));
  if (dirs.size > 1) return;
  if (dirs.size) base = absolute([...dirs][0]);
  let inspected;
  let line = args.command ?? args.cmd ?? args.CommandLine ?? args.command_line ?? args.commandLine;
  if (signal === "shell") {
    if (typeof line !== "string" || line.length > 4096) return;
    line = line.trimStart().replace(/^set -e\s*;\s*/, "");
    // Accept a single cd with a separator or a single git -C with a subcommand.
    const prefix = /^(cd|git -C)\s+(?:'([^']+)'|"([^"$\x60\\]+)"|([^\s;&|<>"'$\\\x60*?()]+))\s*(?:(&&|;)\s*|\s+)/.exec(line);
    if (prefix) {
      const [,op,single,double,bare,separator] = prefix;
      if ((op==="cd") !== Boolean(separator)) return;
      const path = single ?? double ?? bare;
      base = absolute(bare?.startsWith("~/") ? resolve(homedir(),bare.slice(2)) : path);
      line = (op==="cd" ? "" : "git ") + line.slice(prefix[0].length);
    }
    if (!base || /(?:^|\s|[;&|])(?:cd|pushd|popd|git\s+-C)\s/.test(line) || /\$\(|\x60/.test(line)) return;
    // A single absolute read is unambiguous. Never assign a mixed-path command to cwd.
    if (/(?:^|\s)["']?(?:\/|~\/|\.\.\/)/.test(line)) {
      const operand = /^(?:cat|head|tail|less)\s+(?:'(\/[^']+)'|"(\/[^"$\x60\\]+)"|(\/[^\s;&|<>"'$\\\x60*?()]+))\s*$/.exec(line);
      if (!operand) return;
      const file = operand[1] ?? operand[2] ?? operand[3];
      if (!existsSync(file) || !statSync(file).isFile()) return;
      inspected = realpathSync(file);
      base = dirname(inspected);
    }
    signal = shellSignal(line);
    const simple = /^(?:cat|head|tail|less) +([a-zA-Z0-9_][a-zA-Z0-9_.\/-]{0,159})$/.exec(line.trim());
    if (simple && !simple[1].split("/").includes("..")) {
      const file = resolve(base,simple[1]);
      if (existsSync(file) && statSync(file).isFile() && realpathSync(file)===file) inspected=file;
    }
  } else {
    const paths = new Set([args.AbsolutePath,args.absolutePath,args.absolute_path,args.Path,args.SearchPath,args.search_path,args.searchPath,args.file_path,args.filePath,args.path,args.DirectoryPath,args.directory_path,args.directoryPath,args.directory,args.dir_path,args.dirPath,args.TargetFile,args.target_file]
      .filter(v=>v!==undefined));
    if (paths.size > 1) return;
    if (paths.size) {
      const file = absolute([...paths][0]);
      if (!file || !existsSync(file)) return;
      const target = realpathSync(file);
      base = statSync(target).isDirectory() ? target : dirname(target);
      if (signal==="inspect" && statSync(target).isFile()) inspected=target;
    }
  }
  if (!signal || !base || !existsSync(base) || !statSync(base).isDirectory()) return;
  const repos = resolve(homedir(),"Repos") + "/";
  const origin = existsSync(cwd) ? realpathSync(cwd) : cwd;
  // The destination is checked again by Predict. Also protect a lab calling out to a real repo.
  if (origin.startsWith(repos) &&
      ["labs","benchmarks","hermes-lab"].includes(origin.slice(repos.length).split("/")[1])) {
    const home = existsSync(MEMORY_HOME) ? realpathSync(MEMORY_HOME) : MEMORY_HOME;
    if (home===resolve(homedir(),".local/share/umbra")) return;
  }
  const root = getRepoRoot(base);
  if (!root) return {outside:true};
  const path = inspected && toRepoRelative(root, inspected);
  // A short local operand is passed only to the recorder, never to task hints.
  return {root,signal,read:path && path.length<=160 && !isSensitiveFile(path) ? path : undefined};
}

/** Handle Antigravity and Codex lifecycle hooks; always fails open with valid protocol JSON. */
export function handleHook(harness, eventName) {
  const outputForStop = harness === "antigravity" ? '{"decision":"stop"}' : "{}";
  try {
    const payload = readStdinSync();
    // Child agents share the parent session id. Keep their instructions and
    // tool signals out of the parent stream, but enforce managed edit conflicts.
    if (harness==="claude" && (!payload.session_id || !payload.cwd ||
        (payload.hook_event_name && payload.hook_event_name!==eventName) ||
        (payload.agent_id && eventName!=="PreToolUse"))) {
      console.log("{}");
      return;
    }
    if (harness==="codex" && eventName==="Stop" && !payload.session_id) {
      const thread = codexThread();
      if (thread) updateState(state=>{
        const session = state.sessions["codex:"+thread];
        if (!session?.pendingRead) return null;
        delete session.pendingRead;
      });
    }
    const supplied = harness === "antigravity" ? payload.conversationId : payload.session_id;
    // A verified thread may carry an outside prompt into a later read. Never
    // substitute environment identity for an edit, a lease or a Git checkpoint.
    const outsideThread = !supplied && harness==="codex" && eventName==="UserPromptSubmit" &&
      payload.cwd && !getRepoRoot(payload.cwd) ? codexThread() : null;
    const sessionId = supplied || outsideThread || "unknown-session";
    const transcriptPath =
      (harness === "antigravity" ? payload.transcriptPath : payload.transcript_path) || "";
    const workspaceFirst = Array.isArray(payload.workspacePaths) ? payload.workspacePaths[0] : "";
    const cwd = payload.cwd || workspaceFirst || process.cwd();
    const stepIdx = Number.isInteger(payload.stepIdx) ? payload.stepIdx : -1;

    if (eventName === "PreToolUse") {
      const groups = new Map();
      for (const path of extractEditedPaths(harness,payload).paths) {
        const file = resolve(cwd,path);
        let parent = dirname(file);
        while (!existsSync(parent) && dirname(parent)!==parent) parent=dirname(parent);
        const root = getRepoRoot(parent);
        if (!root) continue;
        if (!groups.has(root)) groups.set(root,[]);
        groups.get(root).push(file);
      }
      let reason;
      for (const [root,paths] of groups) {
        const report=notify(root,harness,sessionId,eventName,paths);
        if (report.blocked) { reason=report.blocked; break; }
        if (report.overlap) console.error("Umbra overlap in a separate checkout.");
        if (!report.mode && report.guidance) console.error(report.guidance);
      }
      const reply = harness==="antigravity" ? {decision:reason?"deny":"allow",reason}
        : reason ? {hookSpecificOutput:{hookEventName:eventName,permissionDecision:"deny",permissionDecisionReason:reason}} : {};
      console.log(JSON.stringify(reply));
      return;
    }
    if (eventName === "PreInvocation") {
      // Antigravity starts a session only once. Repeated model calls are deduplicated
      // in the scoped Predict stream. Never inject guidance or acquire a lease here.
      if (harness === "antigravity" && payload.workspacePaths?.length === 1 &&
          (!payload.rootConversationId || payload.rootConversationId === sessionId) &&
          typeof payload.lastUserInput === "string" && payload.lastUserInput.trim()) {
        const root = getRepoRoot(workspaceFirst);
        if (!root) markAntigravity(payload,cwd,sessionId);
        if (root && (!payload.cwd || payload.cwd===workspaceFirst || getRepoRoot(payload.cwd) === root)) {
          notify(root,harness,sessionId,eventName,[],{
            prompt: scrubSecrets(singleLine(payload.lastUserInput, 240)),
          });
        }
      }
      process.stdout.write("{}\n");
      return;
    }
    if (eventName === "PostToolUse") {
      const signal = signalFor(harness, payload);
      if (signal) {
        const target = observation(harness,payload,cwd,signal);
        // Use a verified thread only for an observation, never to claim ownership.
        const actor = harness === "codex" && !payload.session_id ? codexThread() : sessionId;
        let context;
        try {
          context = takeRequest(harness,payload,cwd,actor,target);
        } catch {
          // Broken session metadata must not drop a verified observation.
        }
        if (target?.root && actor) notify(target.root,harness,actor,eventName,[],{signal:target.signal,read:target.read,...context});
        process.stdout.write("{}\n");
        return;
      }
    }
    const state = readState();
    const sessKey = `${harness}:${sessionId}`;
    const sessState = state.sessions[sessKey] || { turnRepos: [], turnSpooledByRepo: {} };

    let promptExcerpt = "";
    if (harness === "antigravity") {
      promptExcerpt = payload.lastUserInput || "";
    } else {
      promptExcerpt = payload.prompt || payload.user_prompt || sessState.lastPrompt || "";
    }
    promptExcerpt = scrubSecrets(singleLine(promptExcerpt, 240));

    if (eventName === "UserPromptSubmit") {
      const root = outsideThread ? null : getRepoRoot(cwd);
      const report=notify(root,harness,sessionId,eventName,[],{prompt:promptExcerpt});
      const origin = !root && (payload.prompt || payload.user_prompt) && pendingOrigin(harness,payload,cwd,sessionId);
      updateState(current => {
        current.sessions[sessKey] = {
          pendingRead: origin ? readMarker(origin,payload.prompt || payload.user_prompt) : undefined,
          turnId: randomUUID(), lastPrompt: promptExcerpt,
          turnRepos: [], turnSpooledByRepo: {}, updatedAt: new Date().toISOString(),
        };
      });
      const context=report.mode==="managed" ? report.guidance : "";
      console.log(JSON.stringify(context ? {hookSpecificOutput:{hookEventName:eventName,additionalContext:context}} : {}));
      return;
    }

    if (eventName === "SessionStart") {
      const info = getRepoInfo(cwd);
      if (!info && harness==="antigravity") markAntigravity(payload,cwd,sessionId);
      if (info && info.head) {
        captureCheckpoint({
          info,
          harness,
          sessionId,
          promptExcerpt,
          transcriptPath,
        });
      }
      const hints=sessionHints(MEMORY_HOME,info?.checkoutRoot,harness,payload);
      if (info?.head && (payload.cwd || workspaceFirst) && !(payload.workspacePaths?.length>1)) {
        const {guidance}=notify(info.checkoutRoot,harness,sessionId,eventName,[],{prompt:payload.lastUserInput ? promptExcerpt : ""});
        if (guidance && (harness==="codex" || harness==="claude")) {
          const prior=hints.hookSpecificOutput?.additionalContext || "";
          hints.hookSpecificOutput={hookEventName:eventName,additionalContext:[prior,guidance].join(" ").trim()};
        } else if (guidance && harness==="antigravity") {
          (hints.injectSteps??=[]).push({systemMessage:{systemMessage:guidance}});
        }
      }
      console.log(JSON.stringify(hints));
      return;
    }

    if (eventName === "PostToolUse") {
      const { toolName, paths } = extractEditedPaths(harness, payload);
      if (paths.length > 0) {
        // Scope lookups to this event. A nested checkout can have a different root.
        const directories = new Map();
        function lookup(dir) {
          if (!directories.has(dir)) directories.set(dir, getRepoInfo(dir));
          return directories.get(dir);
        }
        const events = [];
        const turnRepos = new Set();
        const turnSpooledByRepo = {};
        const now = new Date().toISOString();

        const seen = new Set();
        for (const rawPath of paths) {
          const absPath = isAbsolute(rawPath) ? resolve(rawPath) : resolve(cwd, rawPath);
          const fileRepo = lookup(dirname(absPath)) || lookup(cwd);
          const checkoutRoot = fileRepo ? fileRepo.checkoutRoot : resolve(cwd);
          const repoRoot = fileRepo ? fileRepo.repoRoot : checkoutRoot;
          if (fileRepo && !seen.has(checkoutRoot)) {
            notify(checkoutRoot,harness,sessionId,eventName,[],{prompt:harness==="antigravity"?promptExcerpt:"",paths:paths.slice(0,8)
              .map(p=>toRepoRelative(checkoutRoot,resolve(cwd,p))).filter(p=>p && p.length<=160 && !isSensitiveFile(p))});
            seen.add(checkoutRoot);
          }
          const repoName = fileRepo ? fileRepo.repoName : basename(repoRoot);
          const relPath = fileRepo ? toRepoRelative(checkoutRoot, absPath) : rawPath;
          if (!relPath || isSensitiveFile(relPath)) continue;

          const hunks = fileRepo ? getHunkHeaders(checkoutRoot, relPath) : "";
          const id = makeHashId(harness, sessionId, String(stepIdx), toolName, checkoutRoot, relPath, now);
          events.push({
            type: "provenance",
            id,
            harness,
            repo_root: repoRoot,
            repo_name: repoName,
            file_path: relPath,
            tool_name: toolName || "unknown",
            git_branch: fileRepo?.branch || "",
            git_head: fileRepo?.head || "",
            hunk_headers: hunks,
            session_id: sessionId,
            step_idx: stepIdx,
            transcript_path: transcriptPath,
            prompt_excerpt: promptExcerpt,
            created_at: now,
          });

          if (fileRepo && fileRepo.head) {
            turnRepos.add(fileRepo.checkoutRoot);
            const repoSpooled = new Set(turnSpooledByRepo[fileRepo.checkoutRoot] || []);
            repoSpooled.add(relPath);
            turnSpooledByRepo[fileRepo.checkoutRoot] = [...repoSpooled];
          }
        }

        updateState(current => {
          appendSpool(events);
          const session = current.sessions[sessKey] ??= {};
          if (session.turnId !== sessState.turnId) return null;
          session.turnRepos = [...new Set([...(session.turnRepos || []), ...turnRepos])];
          session.turnSpooledByRepo ??= {};
          for (const [root, paths] of Object.entries(turnSpooledByRepo)) {
            const prior = session.turnSpooledByRepo[root] || [];
            session.turnSpooledByRepo[root] = [...new Set([...prior, ...paths])];
          }
          session.updatedAt = now;
          session.revision = (session.revision || 0) + 1;
        });
      }
      process.stdout.write("{}\n");
      return;
    }

    if (eventName === "Stop") {
      const repoRoots = new Set(sessState.turnRepos || []);
      const cwdRepo = getRepoInfo(cwd);
      if (cwdRepo && cwdRepo.head) {
        repoRoots.add(cwdRepo.checkoutRoot);
      }
      const turnSpooledByRepo = sessState.turnSpooledByRepo || {};

      for (const checkoutRoot of repoRoots) {
        notify(checkoutRoot,harness,sessionId,eventName);
        const info = getRepoInfo(checkoutRoot);
        if (!info || !info.head) continue;
        const alreadySpooled = new Set(turnSpooledByRepo[info.checkoutRoot] || []);
        const cp = captureCheckpoint({
          info,
          harness,
          sessionId,
          promptExcerpt,
          transcriptPath,
        });
        if (cp && cp.changedFiles.length > 0) {
          const now = new Date().toISOString();
          const events = [];
          for (const relPath of cp.changedFiles) {
            if (alreadySpooled.has(relPath) || isSensitiveFile(relPath)) continue;
            const hunks = getHunkHeaders(info.checkoutRoot, relPath);
            const id = makeHashId(harness, sessionId, "turn_diff", info.checkoutRoot, String(cp.turnNum), relPath);
            events.push({
              type: "provenance",
              id,
              harness,
              repo_root: info.repoRoot,
              repo_name: info.repoName,
              file_path: relPath,
              tool_name: "turn_diff",
              git_branch: info.branch,
              git_head: info.head,
              hunk_headers: hunks,
              session_id: sessionId,
              step_idx: -1,
              transcript_path: transcriptPath,
              prompt_excerpt: promptExcerpt,
              created_at: now,
            });
          }
          appendSpool(events);
        }
      }

      updateState(current => {
        const session = current.sessions[sessKey];
        if (!session || session.turnId !== sessState.turnId || session.revision !== sessState.revision) return null;
        delete session.pendingRead;
        delete session.readConsumed;
        session.turnRepos = [];
        session.turnSpooledByRepo = {};
      });
      drainSpool();
      process.stdout.write(`${outputForStop}\n`);
      return;
    }

    process.stdout.write("{}\n");
  } catch (err) {
    logHookError(harness, eventName, err);
    process.stdout.write(`${eventName === "Stop" ? outputForStop : "{}"}\n`);
  }
}
