//! Recognize literal reads. Never evaluate a shell expression or forward command text.
use super::*;
use regex_lite::Regex;
fn millis() -> Result<u64> {
    Ok(std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_millis() as u64)
}
pub(crate) fn thread() -> Option<String> {
    let value = std::env::var("CODEX_THREAD_ID").ok()?;
    if std::env::var("CODEX_SESSION_ID").is_ok_and(|s| !s.is_empty() && s != value) {
        return None;
    }
    Regex::new("(?i)^[a-f0-9]{8}(-[a-f0-9]{4}){3}-[a-f0-9]{12}$")
        .ok()?
        .is_match(&value)
        .then_some(value)
}
mod targets;
use targets::*;
const WORKDIR: &[&str] = &[
    "workdir",
    "cwd",
    "Cwd",
    "working_directory",
    "workingDirectory",
];
const COMMAND: &[&str] = &[
    "command",
    "cmd",
    "CommandLine",
    "command_line",
    "commandLine",
];
struct Target {
    repo: Option<crate::store::Scope>,
    signal: &'static str,
    file: Option<String>,
    requested: Option<String>,
}
fn exit_codes(v: &Value) -> impl Iterator<Item = i64> {
    [&v["exit_code"], &v["exitCode"]]
        .into_iter()
        .filter_map(Value::as_i64)
}

#[derive(Clone, Copy)]
pub(super) enum ToolStatus {
    Cancelled,
    Failed,
    Completed { confirmed: bool },
}

impl Turn<'_> {
    fn collectable(&self) -> bool {
        !self.disabled
            && matches!(self.host, "codex" | "antigravity")
            && self.policy != "off"
            && self.cwd.is_absolute()
            && self
                .cwd
                .canonicalize()
                .is_ok_and(|cwd| !crate::predict::excluded(self.home, self.user, self.policy, &cwd))
    }
    pub(super) fn diagnostic(&self, reason: &'static str) {
        if self.collectable() {
            // Count hook envelopes separately from requests bound to a project.
            let source = match reason {
                "deferred" | "pre_invocation" | "session_start" if self.projectless() => {
                    Some("empty_workspace")
                }
                "deferred" | "pre_invocation" | "session_start" => Some("outside_git"),
                _ => None,
            };
            let _ = crate::predict::intake(self.home, self.host, reason, source);
        }
    }
    pub(super) fn outside_request(&self, actor: &str, raw: &str, clean: &str) -> bool {
        if self.disabled
            || !self.payload["agent_id"].is_null()
            || (self.projectless()
                && !matches!(self.event, "Stop")
                && !(self.event == "PreInvocation" && self.payload["invocationNum"] == 0))
            || self.payload["cwd"]
                .as_str()
                .zip(self.payload["workspacePaths"][0].as_str())
                .is_some_and(|(a, b)| a != b)
            || self.policy == "off"
            || self.origin(actor).is_none()
            || !self.cwd.is_absolute()
            || !targets::intact_request(raw.trim(), clean)
            || !matches!(self.host, "codex" | "antigravity")
        {
            return false;
        }
        // Antigravity's plan mode prepends its slash command to the hook input.
        // Recognize only that envelope, and only for resolving the target.
        let target_text = if self.host == "antigravity" {
            clean.strip_prefix("/plan ").unwrap_or(clean)
        } else {
            clean
        };
        // A window with no workspace cannot supply a relative base. Require
        // a repository declaration or explicit home path and a matching root actor.
        let repos = self.user.join("Repos");
        let normalized;
        // Normalize a literal checkout path only at a word boundary. The
        // existing full-request grammar must still prove one managed target.
        let target_text = if let Some(base) = repos.to_str()
            && let Some((before, after)) = target_text.split_once(base)
            && (before.is_empty() || before.ends_with(' '))
            && after.starts_with('/')
        {
            normalized = format!("{before}~/Repos{after}");
            &normalized
        } else {
            target_text
        };
        let Some(name) = named_project(target_text, self.projectless()) else {
            return false;
        };
        let Ok(cwd) = self.cwd.canonicalize() else {
            return false;
        };
        if crate::predict::excluded(self.home, self.user, self.policy, &cwd) {
            return false;
        }
        let Ok(db) = crate::store::open(self.home, "live", uid()) else {
            return false;
        };
        let lower = name.to_ascii_lowercase();
        let mut target = None;
        // Fixed candidates only. Check managed identities before touching a
        // candidate directory. Never choose between two managed checkouts.
        let bases = if self.projectless() || target_text.contains("~/Repos/") {
            BTreeSet::from([repos])
        } else if target_text.contains('/') {
            // A relative file operand belongs to the starting directory only.
            BTreeSet::from([cwd])
        } else {
            BTreeSet::from([cwd, repos])
        };
        let leaves = if target_text.contains("~/Repos/") {
            BTreeSet::from([name])
        } else {
            BTreeSet::from([name, lower.as_str()])
        };
        for dir in bases
            .iter()
            .flat_map(|base| leaves.iter().map(move |leaf| base.join(leaf)))
        {
            let dot = dir.join(".git");
            let Some(id) = dot.to_str().and_then(|s| crate::store::digest(&[s]).ok()) else {
                continue;
            };
            if crate::store::mode(&db, &id).ok().as_deref() != Some("managed") {
                continue;
            }
            if target.is_some() || dot.canonicalize().ok().as_ref() != Some(&dot) {
                return false;
            }
            let Ok(scope) = crate::store::Scope::at(&dir) else {
                return false;
            };
            if scope.project != id || scope.root != dir {
                return false;
            }
            target = Some(scope);
        }
        let Some(scope) = target else { return false };
        // Prediction only. Never inject guidance, create tasks, claim a checkout or grant access.
        crate::predict::learning::observe(
            self.home,
            self.user,
            self.policy,
            &scope,
            self.host,
            actor,
            self.event,
            &json!({"prompt":clean,"named":true,"shadow_managed":true,"detached":self.projectless(),"first":self.payload["invocationNum"]==0}),
            &json!([]),
            &Value::Null,
        )
        .is_ok()
    }

    fn target(&self, args: &Value, kind: &'static str) -> Option<Target> {
        let mut base = (!self.multi() && !self.projectless()).then_some(self.cwd.clone());
        let workdir = choice(args, WORKDIR)?;
        if let Some(p) = workdir {
            base = absolute(base.as_deref(), p)
        }
        let mut leading_read = None;
        let (signal, dir, file) = if kind == "shell" {
            let cmd = choice(args, COMMAND)??;
            if workdir.is_none()
                && !self.multi()
                && matches!(
                    cmd,
                    "pwd"
                        | "uname"
                        | "uname -a"
                        | "git --version"
                        | "node --version"
                        | "python3 --version"
                        | "rustc --version"
                )
            {
                // A successful, standalone environment probe supplies no
                // checkout evidence. Preserve the original deadline.
                return Some(Target {
                    repo: None,
                    signal: "inspect",
                    file: None,
                    requested: None,
                });
            }
            let (signal, dir, file, leading) = shell(cmd, base)?;
            if self.host == "codex" {
                leading_read = leading;
            }
            (signal, dir, file)
        } else if let Some(p) = choice(
            args,
            &[
                "FilePath",
                "Directory",
                "FolderPath",
                "folderPath",
                "folder_path",
                "AbsolutePath",
                "absolutePath",
                "absolute_path",
                "Path",
                "SearchPath",
                "search_path",
                "searchPath",
                "file_path",
                "filePath",
                "path",
                "DirectoryPath",
                "directory_path",
                "directoryPath",
                "directory",
                "dir_path",
                "dirPath",
                "TargetFile",
                "target_file",
            ],
        )? {
            let file = absolute(base.as_deref(), p)?.canonicalize().ok()?;
            if file.is_dir() {
                (kind, file, None)
            } else {
                let dir = file.parent()?.to_owned();
                let is_read = kind == "inspect" && file.is_file();
                (kind, dir, is_read.then_some(file))
            }
        } else {
            (kind, base?, None)
        };
        if !dir.is_dir() {
            return None;
        }
        let user = PathBuf::from(std::env::var_os("HOME")?);
        if crate::predict::excluded(self.home, &user, "", &self.cwd.canonicalize().ok()?) {
            return None;
        }
        let repo = crate::store::Scope::at(&dir).ok();
        let scoped = |p: &PathBuf| {
            let root = &repo.as_ref()?.root;
            relative(root, p).filter(|s| s.len() <= 160)
        };
        let mut file = file.as_ref().and_then(scoped);
        let mut requested = None;
        if let Some(first) = leading_read
            && local_operand(&first.file, &dir)
        {
            if exit_codes(&self.payload["tool_response"]).any(|code| code == 0) {
                file = first.confirmed_on_success.as_ref().and_then(scoped);
            }
            if file.is_none() {
                requested = scoped(&first.file);
            }
        }
        Some(Target {
            repo,
            signal,
            file,
            requested,
        })
    }
    pub(super) fn multi(&self) -> bool {
        self.payload["workspacePaths"]
            .as_array()
            .is_some_and(|v| v.len() > 1)
    }
    // Multiple workspace folders are safe only when every one resolves to
    // the very same checkout. Never infer from a common parent or sibling.
    pub(super) fn same_workspace(&self, repo: &Path) -> bool {
        !self.multi()
            || self.payload["workspacePaths"]
                .as_array()
                .is_some_and(|paths| {
                    paths.len() <= 8
                        && paths.iter().skip(1).all(|v| {
                            v.as_str()
                                .map(Path::new)
                                .filter(|p| p.is_absolute())
                                .and_then(root)
                                .as_deref()
                                == Some(repo)
                        })
                })
    }
    // Outside-of-project windows sometimes declare an empty workspace.
    // The hook process directory is not a project binding.
    pub(super) fn projectless(&self) -> bool {
        self.host == "antigravity"
            && self.payload["cwd"].is_null()
            && self.payload["workspacePaths"]
                .as_array()
                .is_some_and(Vec::is_empty)
    }
    fn ag_workspace(&self) -> Option<&Path> {
        let paths = &self.payload["workspacePaths"];
        let value = if paths.is_null() || paths.as_array().is_some_and(Vec::is_empty) {
            &self.payload["cwd"]
        } else {
            paths.as_array()?.first()?
        };
        let path = Path::new(value.as_str()?);
        path.is_absolute().then_some(path)
    }
    fn origin(&self, actor: &str) -> Option<String> {
        let p = self.payload;
        if self.host == "claude"
            || actor == "unknown-session"
            || self.multi()
            || ["UMBRA_COORD", "UMBRA_PREDICT"]
                .iter()
                .any(|k| std::env::var(k).as_deref() == Ok("off"))
        {
            return None;
        }
        if self.host == "codex" {
            let cwd = p["cwd"].as_str()?;
            if !p["workspacePaths"].is_null()
                && !p["workspacePaths"]
                    .as_array()
                    .is_some_and(|roots| roots.is_empty() || roots[0] == cwd)
            {
                return None;
            }
        } else {
            if self.projectless() {
                return (p["rootConversationId"] == actor)
                    .then(|| key(&[self.host, actor, "<projectless>"]));
            }
            let workspace = self.ag_workspace()?;
            if p["rootConversationId"].as_str().is_some_and(|s| s != actor) || workspace != self.cwd
            {
                return None;
            }
        }
        Some(key(&[self.host, actor, self.cwd.to_str()?]))
    }
    pub(super) fn marker(&self, actor: &str, raw: &str, clean: &str) -> Result<Value> {
        let Some(origin) = self
            .origin(actor)
            .filter(|_| !raw.trim().is_empty() && !clean.is_empty() && self.collectable())
        else {
            return Ok(Value::Null);
        };
        let id = uuid()?;
        let mut row = json!({"id":id,"at":millis()?,"origin":origin});
        if raw.encode_utf16().count() <= 240
            && !raw.contains(['\r', '\n'])
            && !clean.is_empty()
            && raw.split_whitespace().collect::<Vec<_>>().join(" ") == clean
        {
            row["input"] = json!(key(&[&id, clean]))
        }
        if self.host == "antigravity" {
            row["echo"] = json!(key(&[&id, raw]))
        }
        Ok(row)
    }
    pub(super) fn take(
        &self,
        actor: &str,
        target: Option<Option<&Path>>,
        data: &mut Value,
    ) -> Result<()> {
        let k = format!("{}:{actor}", self.host);
        let state = read(self.home)?;
        let Some(id) = state["sessions"][&k]["pendingRead"]["id"].as_str() else {
            return Ok(());
        };
        let mut rejection = None;
        edit(self.home, |current| {
            let session = &mut current["sessions"][&k];
            if session["pendingRead"]["id"] != id {
                return Ok(false);
            }
            let marker = session["pendingRead"].take();
            let valid = marker["at"]
                .as_u64()
                .is_some_and(|at| millis().is_ok_and(|now| now >= at && now - at <= 300000))
                && self.origin(actor).is_some_and(|s| marker["origin"] == s);
            if valid && matches!(target, Some(None)) {
                return Ok(false);
            }
            rejection = Some(if !valid {
                "expired_or_mismatched"
            } else if target.is_none() {
                "ambiguous_operation"
            } else {
                "unconfirmed_input"
            });
            let ag = self.host == "antigravity";
            if ag {
                // Keep the existing one-turn keyed echo briefly so a duplicate
                // first invocation cannot rearm a consumed link.
                session["readConsumed"] = json!({"id":id,"echo":marker["echo"]})
            }
            session
                .as_object_mut()
                .ok_or("session")?
                .remove("pendingRead");
            if valid
                && target
                    .flatten()
                    .is_some_and(|p| self.projectless() || p != self.cwd)
            {
                let input = if ag {
                    &self.payload["lastUserInput"]
                } else {
                    &session["lastPrompt"]
                };
                if let Some(text) = input.as_str().filter(|s| !s.is_empty())
                    && (!ag || marker["echo"] == key(&[id, text]))
                {
                    let linked = Scrubber::new()?.clean(text, 240);
                    data["linkedComplete"] = json!(marker["input"] == key(&[id, &linked]));
                    if self.projectless() {
                        data["boundary_only"] = json!(true);
                    } else {
                        data["linked"] = json!(linked);
                    }
                    data["linkedAt"] = marker["at"].clone();
                    rejection = None;
                }
            }
            Ok(true)
        })?;
        if let Some(code) = rejection {
            self.diagnostic(code);
        }
        Ok(())
    }

    // A cancellation is neither a failed tool nor evidence of a successful edit.
    pub(super) fn tool_status(&self) -> ToolStatus {
        let p = self.payload;
        let ag = self.host == "antigravity";
        let envelopes = [p, &p["toolCall"], &p["tool_response"], &p["toolResult"]];
        let mut failed = false;
        let mut ok = false;
        for (index, v) in envelopes.iter().enumerate() {
            if matches!(
                v["status"].as_str(),
                Some("blocked" | "canceled" | "cancelled" | "denied")
            ) {
                return ToolStatus::Cancelled;
            }
            // Only typed envelope fields are status evidence. A conflicting
            // nonzero exit always wins over a success flag.
            for code in exit_codes(v) {
                failed |= code != 0;
                ok |= code == 0;
            }
            failed |= v["success"] == false
                || v["is_error"] == true
                || v["isError"] == true
                || matches!(v["status"].as_str(), Some("failed" | "error" | "failure"))
                || match &v["error"] {
                    Value::Null | Value::Bool(false) => false,
                    Value::String(message) if ag && index == 0 => !message.is_empty(),
                    _ => true,
                };
            ok |= v["success"] == true
                || v["status"] == "success"
                || (ag && index == 0 && v["error"] == "");
        }
        if failed {
            ToolStatus::Failed
        } else {
            ToolStatus::Completed { confirmed: ok }
        }
    }
    pub(super) fn record_reply(&self, data: &mut Value, ok: bool) {
        let p = self.payload;
        let ag = self.host == "antigravity";
        if ok {
            data["tool_ok"] = json!(true);
        } else {
            // Record the form of a reply, never its content or length.
            let response = if ag {
                &p["toolResult"]
            } else {
                &p["tool_response"]
            };
            data["reply"] = json!(match response {
                Value::Null => "missing",
                Value::String(v) if v.is_empty() => "empty",
                Value::String(_) => "text",
                _ => "other",
            });
        }
    }
    pub(super) fn intercept(&self, output: &mut Value) -> Result<bool> {
        let p = self.payload;
        let ag = self.host == "antigravity";
        // Child instructions cannot replace a parent's pending user submission.
        if matches!(self.event, "UserPromptSubmit" | "PreInvocation") && !p["agent_id"].is_null() {
            return Ok(true);
        }
        if self.event == "PostToolUse" {
            let tool = &p["toolCall"];
            let name = if ag { &tool["name"] } else { &p["tool_name"] };
            let Some(kind) = crate::hooks::observation_kind(name.as_str().unwrap_or_default())
            else {
                return Ok(false);
            };
            let status = self.tool_status();
            let ok = match status {
                ToolStatus::Cancelled => return Ok(true),
                ToolStatus::Failed => false,
                ToolStatus::Completed { confirmed } => confirmed,
            };
            let failed = matches!(status, ToolStatus::Failed);
            let shadow = matches!(self.host, "codex" | "antigravity") && p["agent_id"].is_null();
            if failed && (!shadow || self.disabled || self.multi()) {
                return Ok(true);
            }
            let args = if ag {
                match (tool.get("args"), tool.get("arguments")) {
                    (Some(a), Some(b)) if a != b => return Ok(true),
                    (None, Some(b)) => b,
                    _ => &tool["args"],
                }
            } else {
                &p["tool_input"]
            };
            // Some adapters serialize tool arguments separately. Reject malformed
            // envelopes instead of assigning an unrelated read to the current repo.
            let decoded;
            let args = if args.is_null() {
                // Name-only read hooks are valid when the host provides a workspace.
                decoded = json!({});
                &decoded
            } else if let Some(raw) = args.as_str() {
                decoded = serde_json::from_str::<Value>(raw).unwrap_or_default();
                &decoded
            } else {
                args
            };
            let target = args.is_object().then(|| self.target(args, kind)).flatten();
            let actor = if self.host == "codex" && self.session == "unknown-session" {
                thread().unwrap_or_default()
            } else {
                self.session.into()
            };
            if actor.is_empty() || actor == "unknown-session" {
                return Ok(true);
            }
            let event = crate::event::Event {
                home: self.home,
                user: self.user,
                policy: self.policy,
                host: self.host,
                session: &actor,
                name: self.event,
            };
            // Count only process exits from literal test commands. A tool
            // envelope can report success for a process that merely started.
            let mut data = json!({});
            if shadow
                && !self.multi()
                && target.as_ref().is_some_and(|t| t.signal == "attempt")
                && let Some(Some(cmd)) = choice(args, COMMAND)
                && !cmd.contains([';', '&', '|', '<', '>', '\n', '\r', '`', '$', '#'])
                && !cmd.split_whitespace().any(|a| {
                    matches!(
                        a,
                        "--help" | "-h" | "--version" | "--collect-only" | "--list"
                    )
                })
            {
                let mut codes = [p, &p["toolCall"], &p["tool_response"], &p["toolResult"]]
                    .into_iter()
                    .flat_map(exit_codes);
                data["test_exit"] = json!(match codes.next() {
                    Some(0) if !failed && codes.all(|v| v == 0) => "zero",
                    Some(n) if n != 0 && codes.all(|v| v == n) => "nonzero",
                    _ => "unknown",
                });
            }
            // Never consume a pending prompt, attach a path or credit an operation on error.
            if failed {
                if let Some(Target {
                    repo: Some(repo),
                    signal,
                    ..
                }) = target
                {
                    data["signal"] = json!(signal);
                    data["tool_error"] = json!(true);
                    let _ = event.dispatch_in(repo, &self.cwd, data, &[]);
                }
                return Ok(true);
            }
            if self
                .take(
                    &actor,
                    target
                        .as_ref()
                        .map(|t| t.repo.as_ref().map(|r| r.root.as_path())),
                    &mut data,
                )
                .is_err()
            {
                data = json!({})
            }
            if let Some(Target {
                repo: Some(repo),
                signal,
                file,
                requested,
            }) = target
            {
                if shadow && !self.multi() {
                    self.record_reply(&mut data, ok);
                    if ok && signal == "inspect" && kind != "shell" {
                        let reply = if ag {
                            &p["toolResult"]
                        } else {
                            &p["tool_response"]
                        };
                        // Accept exactly one explicit count. Never inspect the reply text.
                        if let (Some(value), None) | (None, Some(value)) =
                            (reply.get("bytesRead"), reply.get("bytes_read"))
                            && let Some(bytes @ 1..=16_777_216) = value.as_u64()
                        {
                            data["read_bytes"] = json!(bytes);
                        }
                        if args.as_object().is_some_and(|m| {
                            m.keys().any(|k| {
                                matches!(
                                    k.to_ascii_lowercase().replace('_', "").as_str(),
                                    "startline"
                                        | "endline"
                                        | "offset"
                                        | "limit"
                                        | "range"
                                        | "lines"
                                        | "start"
                                        | "end"
                                        | "linestart"
                                        | "lineend"
                                )
                            })
                        }) {
                            data["partial"] = json!(true);
                        }
                    }
                }
                data["signal"] = json!(signal);
                data["shell_read"] = json!(kind == "shell");
                if self.host == "codex"
                    && matches!(signal, "inspect" | "search")
                    && let Some(Some(id)) = choice(p, &["tool_use_id", "tool_call_id", "call_id"])
                    && id.len() <= 128
                {
                    data["call_id"] = json!(id);
                }
                if let Some(path) = requested {
                    data["requested"] = json!(path);
                }
                if let Some(path) = file {
                    data["read"] = json!(path)
                }
                if !self.disabled {
                    let _ = event.dispatch_in(repo, &self.cwd, data, &[]);
                }
            }
            return Ok(true);
        }
        if self.host == "codex"
            && self.session == "unknown-session"
            && self.event == "Stop"
            && let Some(id) = thread()
        {
            if self.payload["cwd"].is_string()
                && self.cwd.is_absolute()
                && self.payload["agent_id"].is_null()
                && let Some(dir) = root(&self.cwd)
            {
                self.observe_thread(&dir, &id, "");
            }
            let state = read(self.home)?;
            if let Some(last) = state["sessions"][format!("codex:{id}")]["lastPrompt"].as_str()
                && root(&self.cwd).is_none()
            {
                self.outside_request(&id, last, last);
            }
            edit(self.home, |state| {
                Ok(state["sessions"][format!("codex:{id}")]
                    .as_object_mut()
                    .is_some_and(|s| s.remove("pendingRead").is_some()))
            })?;
        }
        if ag
            && self.event == "PreInvocation"
            && self.projectless()
            && p["lastUserInput"]
                .as_str()
                .is_none_or(|s| s.trim().is_empty())
        {
            self.diagnostic("empty_input");
        }
        if ag
            && matches!(self.event, "PreInvocation" | "SessionStart")
            && let Some(input) = p["lastUserInput"].as_str().filter(|s| !s.trim().is_empty())
        {
            let pre = self.event == "PreInvocation";
            let workspace = self.ag_workspace();
            let dir = if pre || self.projectless() {
                workspace.and_then(root)
            } else {
                root(&self.cwd)
            };
            let clean = Scrubber::new()?.clean(input, 240);
            if let Some(repo) = dir {
                if pre
                    && self.same_workspace(&repo)
                    && p["rootConversationId"]
                        .as_str()
                        .is_none_or(|id| id == self.session)
                    && root(&self.cwd).as_ref() == Some(&repo)
                {
                    let report = self.notify(
                        &repo,
                        self.session,
                        json!({"prompt":clean,"first":p["invocationNum"]==0}),
                    );
                    if let Some(hint) = report["hint"].as_str() {
                        *output = json!({"injectSteps":[{"systemMessage":{"systemMessage":hint}}]});
                    }
                }
            } else {
                if pre && p["invocationNum"].as_u64().is_some_and(|n| n > 0) {
                    return Ok(true);
                }
                if self.outside_request(self.session, input, &clean) {
                    edit(self.home, |state| {
                        Ok(state["sessions"][format!("antigravity:{}", self.session)]
                            .as_object_mut()
                            .is_some_and(|row| row.remove("pendingRead").is_some()))
                    })?;
                    return Ok(pre);
                }
                let marker = self.marker(self.session, input, &clean)?;
                if !marker.is_null() {
                    let mut armed = false;
                    edit(self.home, |state| {
                        let session =
                            &mut state["sessions"][format!("antigravity:{}", self.session)];
                        // A changed first invocation after work can repeat the
                        // same objective. Replace an abandoned prompt only on
                        // an explicit restart. Compare and rearm under one lock.
                        let first = pre && p["invocationNum"] == 0;
                        let prior = if session["readConsumed"].is_object() {
                            &session["readConsumed"]
                        } else {
                            &session["pendingRead"]
                        };
                        if prior.is_object()
                            && (!first
                                || prior["id"]
                                    .as_str()
                                    .is_none_or(|id| prior["echo"] == key(&[id, input]))
                                || (session["pendingRead"].is_object()
                                    && !crate::predict::learning::task_start(
                                        &clean.to_lowercase(),
                                    )))
                        {
                            return Ok(false);
                        }
                        if let Some(map) = session.as_object_mut() {
                            map.remove("readConsumed");
                        }
                        session["pendingRead"] = marker;
                        armed = true;
                        Ok(true)
                    })?;
                    self.diagnostic(if !armed {
                        "already_seen"
                    } else if pre {
                        "pre_invocation"
                    } else {
                        "session_start"
                    });
                } else {
                    self.diagnostic("unverified_origin");
                }
            }
        }
        Ok(self.event == "PreInvocation" || self.event == "SessionStart" && self.projectless())
    }
    pub(super) fn observe_thread(&self, dir: &Path, actor: &str, prompt: &str) {
        if self.disabled || self.policy == "off" || self.payload["agent_id"].is_string() {
            return;
        }
        if let Ok(scope) = crate::store::Scope::at(dir)
            && let Ok(db) = crate::store::open(self.home, "live", uid())
            && crate::store::mode(&db, &scope.project).is_ok_and(|m| m == "managed")
        {
            let _ = crate::predict::learning::observe(
                self.home,
                self.user,
                self.policy,
                &scope,
                "codex",
                actor,
                self.event,
                &json!({"prompt":prompt,"thread":true}),
                &Value::Null,
                &Value::Null,
            );
        }
    }
    pub(super) fn request_actor(&self) -> String {
        if self.host == "codex"
            && self.event == "UserPromptSubmit"
            && self.session == "unknown-session"
            && self.payload["cwd"].is_string()
            && self.payload["agent_id"].is_null()
            && self.cwd.is_absolute()
            && let Some(actor) = thread()
        {
            return actor;
        }
        self.session.into()
    }
}
#[cfg(test)]
mod tests;
