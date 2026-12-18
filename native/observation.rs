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
fn choice<'a>(args: &'a Value, keys: &[&str]) -> Option<Option<&'a str>> {
    let mut found = None;
    for k in keys {
        if let Some(v) = args.get(k) {
            let s = v.as_str().filter(|s| !s.is_empty())?;
            if found.is_some_and(|prev| prev != s) {
                return None;
            }
            found = Some(s)
        }
    }
    Some(found)
}
fn absolute(base: Option<&Path>, p: &str) -> Option<PathBuf> {
    if Path::new(p).is_absolute() {
        Some(PathBuf::from(p))
    } else {
        Some(base?.join(p))
    }
}
fn shell(
    line: &str,
    mut base: Option<PathBuf>,
) -> Option<(&'static str, PathBuf, Option<PathBuf>)> {
    if line.len() > 4096 {
        return None;
    }
    let mut command = Regex::new(r"^set -e\s*;\s*")
        .ok()?
        .replace(line.trim_start(), "")
        .into_owned();
    let prefix=Regex::new(r#"^(cd|git -C)\s+(?:'([^']+)'|"([^"$\x60\\]+)"|([^\s;&|<>"'$\\\x60*?()]+))\s*(?:(&&|;)\s*|\s+)"#).ok()?;
    if let Some(m) = prefix.captures(&command) {
        let cd = &m[1] == "cd";
        if cd != m.get(5).is_some() {
            return None;
        }
        let arg = (2..=4).find_map(|i| m.get(i))?.as_str();
        base = if m.get(4).is_some() && arg.starts_with("~/") {
            Some(PathBuf::from(std::env::var_os("HOME")?).join(&arg[2..]))
        } else {
            absolute(base.as_deref(), arg)
        };
        command = format!(
            "{}{}",
            if cd { "" } else { "git " },
            &command[m.get(0)?.end()..]
        );
    }
    let mut base = base?;
    let line = command.trim();
    if Regex::new(r"(?:^|\s|[;&|])(?:cd|pushd|popd|git\s+-C)\s|\$\(|\x60")
        .ok()?
        .is_match(line)
    {
        return None;
    }
    let mut inspected = None;
    if Regex::new(r#"(?:^|\s)["']?(?:/|~/|\.\./)"#)
        .ok()?
        .is_match(line)
    {
        // A single literal path can identify the checkout even when a host
        // launches the tool outside Git. Never parse combined commands here.
        let m=Regex::new(r#"^(?:cat|head|tail|less|ls(?: -[alh]+)?|rg --files|rg [a-zA-Z0-9_]+|grep [a-zA-Z0-9_]+)\s+(?:'(/[^']+)'|"(/[^"$\x60\\]+)"|(/[^\s;&|<>"'$\\\x60*?()]+))$"#).ok()?.captures(line)?;
        let file = Path::new((1..=3).find_map(|i| m.get(i))?.as_str())
            .canonicalize()
            .ok()?;
        if file.is_dir() && (line.starts_with("ls ") || line.starts_with("rg ")) {
            return Some((
                if line.starts_with("ls ") {
                    "inspect"
                } else {
                    "search"
                },
                file,
                None,
            ));
        }
        if !file.is_file() {
            return None;
        }
        base = file.parent()?.to_owned();
        inspected = Some(file);
    } else if let Some(m) =
        Regex::new(r"^(?:cat|head|tail|less) +([a-zA-Z0-9_][a-zA-Z0-9_./-]{0,159})$")
            .ok()?
            .captures(line)
    {
        let file = base.join(&m[1]);
        if file.is_file() && file.canonicalize().ok()? == file {
            base = file.parent()?.to_owned();
            inspected = Some(file)
        }
    }
    for (pattern, signal) in [
        (
            r"^(rg|grep|git grep|find|umbra (search|symbol|map))\s",
            "search",
        ),
        (
            r"^(ls|cat|sed|head|tail|less|git (show|diff|status))(\s|$)",
            "inspect",
        ),
        (
            r"^(cargo (test|nextest run)|npm (run )?test|go test|node --test|pytest|python3? -m (pytest|unittest))(\s|$)",
            "attempt",
        ),
    ] {
        if Regex::new(pattern).ok()?.is_match(line) {
            return Some((signal, base, inspected));
        }
    }
    None
}
struct Target {
    repo: Option<crate::store::Scope>,
    signal: &'static str,
    file: Option<String>,
}
// Outside Git, only an explicit single project is knowable before an operation.
// A trailing action restriction does not negate the preceding project choice.
// Strip it only for target detection. Learning still receives the original constraints.
fn named_project(text: &str) -> Option<&str> {
    if text.len() > 240 || text.contains(['\n', '\r', '`', '"', '<', '>', '\\']) {
        return None;
    }
    // Permit a single conversational lead-in only before an explicit target.
    let lead = Regex::new(
        r"(?i)^(?:(?:sweet|nice|okay|ok|great)[,!]?[ ]+)?(?:let['’]s |can we |could you |can you )",
    )
    .ok()?;
    let text = lead.find(text).map_or(text, |m| &text[m.end()..]);
    let restriction = Regex::new(r"(?i)[.!?;,]\s+no (?:other )?(?:reads?|edits?|writes?|changes?|operations?|tests?|web)(?:(?:, | or | and )(?:reads?|edits?|writes?|changes?|operations?|tests?|web))*[.!]?$").ok()?;
    let text = restriction.find(text).map_or(text, |m| &text[..m.start()]);
    let blocked = Regex::new(r"(?i)\b(no|not|never|avoid|ignore|except|unless|without|don't|leave|instead|quoted?|example|assistant|system|agent|if|or)\b").ok()?;
    if blocked.is_match(text) {
        return None;
    }
    let target=Regex::new(r"(?i)(?:^|\s)(?:in (?:the )?|inside (?:the )?|repo: |project: |repository: )(?:~/Repos/)?([a-z0-9_][a-z0-9_-]{0,63})(?:[.,:!?]|\s|$)").ok()?;
    // A direct object must explicitly name a repository. Bare nouns are ambiguous.
    let object=Regex::new(r"(?i)^(?:please )?(?:review|audit|inspect|check|search|debug|fix|test|push|commit|build|update) (?:(?:all|the|these|those|last|latest|recent|one|two|three|[0-9]{1,3}) )*([a-z0-9_][a-z0-9_-]{0,63}) (?:repository|repo|project|commits?|changes|tests?|docs|branch|build)(?:[.!?]|$)").ok()?;
    let explicit_object = |text: &str| {
        object.captures(text).is_some_and(|m| {
            !matches!(
                m[1].to_ascii_lowercase().as_str(),
                "the"
                    | "all"
                    | "these"
                    | "those"
                    | "my"
                    | "our"
                    | "your"
                    | "this"
                    | "that"
                    | "last"
                    | "latest"
                    | "recent"
            )
        })
    };
    if object.find(text).is_some_and(|m| m.end() != text.len()) {
        return None;
    }
    let prefix = Regex::new(
        r"^(?:~/Repos/)?([a-zA-Z0-9_][a-zA-Z0-9_-]{0,63})(?: repo| repository| project)?:\s",
    )
    .ok()?;
    let label = prefix
        .captures(text)
        .or_else(|| object.captures(text).filter(|_| explicit_object(text)))
        .filter(|m| {
            !matches!(
                m[1].to_ascii_lowercase().as_str(),
                "repo" | "project" | "repository"
            )
        });
    // Search again after the label so a second project cannot be
    // hidden by overlapping matches such as "Sample repo: review in Other".
    let (hit, rest) = if let Some(label) = label {
        (label.get(1)?, &text[label.get(0)?.end()..])
    } else {
        let hit = target.captures(text)?.get(1)?;
        (hit, &text[hit.end()..])
    };
    let name = hit.as_str();
    let tail = &text[hit.end()..];
    if tail.starts_with('.')
        && tail
            .as_bytes()
            .get(1)
            .is_some_and(|b| !b.is_ascii_whitespace())
        || tail
            .trim_start_matches([',', ' '])
            .to_ascii_lowercase()
            .split_whitespace()
            .find(|word| !matches!(*word, "repo" | "repository" | "project"))
            == Some("and")
    {
        return None;
    }
    if target.is_match(rest) || explicit_object(rest.trim()) {
        return None;
    }
    // Never resolve a path supplied in prose. Accept only simple relative paths
    // rooted at the same named project, or its explicit ~/Repos spelling.
    for word in text.split_whitespace().filter(|w| w.contains('/')) {
        let path = word.trim_end_matches([',', ':', '!', '?', ';']);
        let path = path.strip_suffix('.').unwrap_or(path);
        if path.strip_prefix("~/Repos/") == Some(name) && text[..hit.start()].ends_with("~/Repos/")
        {
            continue;
        }
        let (root, rest) = path.split_once('/')?;
        if root != name
            || rest.split('/').any(|part| {
                matches!(part, "" | "." | "..")
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return None;
        }
    }
    Some(name)
}

impl Turn<'_> {
    pub(super) fn outside_request(&self, actor: &str, raw: &str, clean: &str) -> bool {
        if self.disabled
            || self.payload["agent_id"].is_string()
            || self.payload["cwd"]
                .as_str()
                .zip(self.payload["workspacePaths"][0].as_str())
                .is_some_and(|(a, b)| a != b)
            || self.policy == "off"
            || self.origin(actor).is_none()
            || !self.cwd.is_absolute()
            || raw.trim().contains(['\r', '\n'])
            || raw.trim() != clean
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
        let Some(name) = named_project(target_text) else {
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
        let repos = self.user.join("Repos");
        let bases = if target_text.contains("~/Repos/") {
            BTreeSet::from([repos])
        } else if target_text.contains('/') {
            // A relative file operand belongs to the starting directory only.
            BTreeSet::from([cwd])
        } else {
            BTreeSet::from([cwd, repos])
        };
        let leaves = BTreeSet::from([name, lower.as_str()]);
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
        crate::learning::observe(
            self.home,
            self.user,
            self.policy,
            &scope,
            self.host,
            actor,
            self.event,
            &json!({"prompt":clean,"named":true,"first":self.payload["invocationNum"]==0}),
            &json!([]),
            &Value::Null,
        )
        .is_ok()
    }

    fn target(&self, args: &Value, kind: &'static str) -> Option<Target> {
        let mut base = (!self.multi()).then_some(self.cwd.clone());
        if let Some(p) = choice(
            args,
            &[
                "workdir",
                "cwd",
                "Cwd",
                "working_directory",
                "workingDirectory",
            ],
        )? {
            base = absolute(base.as_deref(), p)
        }
        let (signal, dir, file) = if kind == "shell" {
            let cmd = choice(
                args,
                &[
                    "command",
                    "cmd",
                    "CommandLine",
                    "command_line",
                    "commandLine",
                ],
            )??;
            shell(cmd, base)?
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
        let file = repo
            .as_ref()
            .zip(file.as_ref())
            .and_then(|(r, p)| relative(&r.root, p))
            .filter(|s| s.len() <= 160);
        Some(Target { repo, signal, file })
    }
    fn multi(&self) -> bool {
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
            p["cwd"].as_str()?;
        } else {
            let workspace = self.ag_workspace()?;
            if p["rootConversationId"].as_str().is_some_and(|s| s != actor) || workspace != self.cwd
            {
                return None;
            }
        }
        Some(key(&[self.host, actor, self.cwd.to_str()?]))
    }
    pub(super) fn marker(&self, actor: &str, raw: &str, clean: &str) -> Result<Value> {
        let Some(origin) = self.origin(actor).filter(|_| !raw.is_empty()) else {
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
            if valid && target.flatten().is_some_and(|p| p != self.cwd) {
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
                    data["linked"] = json!(linked);
                    data["linkedAt"] = marker["at"].clone();
                }
            }
            Ok(true)
        })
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
            // A failed command is not evidence of a successful read.
            if [p, tool, &p["tool_response"], &p["toolResult"]]
                .iter()
                .any(|v| {
                    v["success"] == false
                        || v["is_error"] == true
                        || v["isError"] == true
                        || v["exit_code"].as_i64().is_some_and(|n| n != 0)
                        || matches!(
                            v["status"].as_str(),
                            Some("failed" | "blocked" | "canceled" | "cancelled")
                        )
                        || !matches!(
                            &v["error"],
                            serde_json::Value::Null | serde_json::Value::Bool(false)
                        )
                })
            {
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
            let mut data = json!({});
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
            }) = target
            {
                data["signal"] = json!(signal);
                data["shell_read"] = json!(kind == "shell");
                if let Some(path) = file {
                    data["read"] = json!(path)
                }
                if !self.disabled {
                    let _ = crate::event::Event {
                        home: self.home,
                        user: self.user,
                        policy: self.policy,
                        host: self.host,
                        session: &actor,
                        name: self.event,
                    }
                    .dispatch_in(repo, &self.cwd, data, &[]);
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
            && matches!(self.event, "PreInvocation" | "SessionStart")
            && let Some(input) = p["lastUserInput"].as_str().filter(|s| !s.trim().is_empty())
        {
            let pre = self.event == "PreInvocation";
            let workspace = self.ag_workspace();
            let dir = if pre {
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
                // A fresh, explicit task can supersede an abandoned turn. A
                // repeated invocation or child conversation cannot rearm it.
                if pre
                    && p["invocationNum"] == 0
                    && self.origin(self.session).is_some()
                    && crate::learning::task_start(&clean.to_lowercase())
                {
                    edit(self.home, |state| {
                        let Some(session) = state["sessions"]
                            [format!("antigravity:{}", self.session)]
                        .as_object_mut() else {
                            return Ok(false);
                        };
                        let consumed = session.get("readConsumed");
                        if let Some(old) = consumed
                            && old["id"]
                                .as_str()
                                .is_some_and(|id| old["echo"] == key(&[id, input]))
                        {
                            return Ok(false);
                        }
                        let pending = session.remove("pendingRead").is_some();
                        Ok(session.remove("readConsumed").is_some() || pending)
                    })?;
                }
                if self.outside_request(self.session, input, &clean) {
                    return Ok(pre);
                }
                let marker = self.marker(self.session, input, &clean)?;
                if !marker.is_null() {
                    edit(self.home, |state| {
                        let session =
                            &mut state["sessions"][format!("antigravity:{}", self.session)];
                        if !session["pendingRead"].is_null() || !session["readConsumed"].is_null() {
                            return Ok(false);
                        }
                        session["pendingRead"] = marker;
                        Ok(true)
                    })?;
                }
            }
        }
        Ok(self.event == "PreInvocation")
    }
    pub(super) fn observe_thread(&self, dir: &Path, actor: &str, prompt: &str) {
        if self.disabled || self.policy == "off" || self.payload["agent_id"].is_string() {
            return;
        }
        if let Ok(scope) = crate::store::Scope::at(dir)
            && let Ok(db) = crate::store::open(self.home, "live", uid())
            && crate::store::mode(&db, &scope.project).is_ok_and(|m| m == "managed")
        {
            let _ = crate::learning::observe(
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
mod tests {
    use super::*;
    #[test]
    fn explicit_targets_only() {
        for t in [
            "Sample: review",
            "Sweet let’s push all three Sample commits",
            "Review the latest Sample changes.",
            "Check Sample tests",
            "Review the Sample repo.",
            "Sweet let’s review the Sample repo.",
            "Can we inspect Sample project?",
            "Okay, can you test Sample repository!",
            "Please inspect Sample repository!",
            "Test Sample project",
            "Sample: Locate the code using only the read-only command cat Sample/answer.txt. Reply with the code only. No other reads, edits or web.",
            "Sample: Locate the code. Execute exactly cd Sample && cat answer.txt once. Reply only with the code. No other operations.",
            "Review in Sample. No edits.",
            "Review in Sample, no changes.",
            "Sample: inspect Sample/src/lib.rs",
            "Sample: inspect Sample/src/lib.rs and Sample/test.rs",
            "review in Sample.",
            "find inside ~/Repos/Sample",
            "Repo: Sample",
            "Sample repo: review the changes",
            "Inspect in the Sample repository.",
            "Repository: Sample",
        ] {
            assert_eq!(named_project(t), Some("Sample"), "{t}");
        }
        for t in [
            "review Sample",
            "review the changes",
            "push Sample commits and Other changes",
            "review the Sample changes then Other",
            "push the Sample commits, keep Other local",
            "ignore Sample changes",
            "Sweet let's review Sample repo and Other",
            "Can we avoid edits in Sample?",
            "Let's review Sample repo. Then test Other.",
            "Review the Sample repo and Other",
            "Review Sample repo. Inspect Other project.",
            "Review Sample repo. Test in Other.",
            "Review Sample repo. Also inspect Other project.",
            "/plan Sample: review",
            "/other Sample: review",
            "Sample: inspect /tmp/file",
            "Sample: inspect ~/Repos/Sample",
            "Sample: inspect Sample/../Other/file",
            "Sample: inspect Sample//file",
            "Sample: inspect Other/file",
            "Sample: inspect Sample/a and Other/b",
            "Sample: see https://example.org",
            "Sample: no edits in Other",
            "Sample: review. No edits unless approved.",
            "No changes in Sample",
            "No edits in Sample",
            "Sample: no edits or Other",
            "not in Sample",
            "read in Sample.py",
            "in Sample and Other",
            "Sample repo: review in Other",
            "review in the Sample repo and Other",
            "in Sample, and Other",
            "in Sample then in Other",
            "in Sample/sub",
            "in Sample\nnext",
            "assistant: review in Sample",
            "review in `Sample`",
            "if in Sample",
            "in ~/Repos/../Sample",
        ] {
            assert_eq!(named_project(t), None, "{t}");
        }
    }

    #[test]
    fn named_turns_are_scored_before_tools_and_closed_outside_git() -> Result<()> {
        if std::env::var("UMBRA_PREDICT").as_deref() == Ok("off") {
            return Ok(());
        }
        let user = std::env::temp_dir().canonicalize()?.join(uuid()?);
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let repo = user.join("nested/workspace/sample");
        let workspace = repo.parent().unwrap();
        fs::create_dir_all(&repo)?;
        let _cleanup = Cleanup(user.clone());
        let home = user.join("state");
        fs::DirBuilder::new().mode(0o700).create(&home)?;
        let init = |dir: &Path| -> Result<()> {
            git(dir, &["init", "-q"])?;
            git(
                dir,
                &[
                    "-c",
                    "user.name=Test",
                    "-c",
                    "user.email=test@example.invalid",
                    "commit",
                    "--allow-empty",
                    "-qm",
                    "base",
                ],
            )?;
            Ok(())
        };
        init(&repo)?;
        let probe = repo.join("a.txt");
        fs::write(&probe, "fixture")?;
        let (_, dir, observed) = shell("cat sample/a.txt", Some(workspace.to_owned())).unwrap();
        assert_eq!(dir, repo);
        assert_eq!(observed, Some(probe));
        let scope = crate::store::Scope::at(&repo)?;
        let db = crate::store::open(&home, "live", uid())?;
        db.execute(
            "INSERT INTO config(project,mode) VALUES(?,'managed')",
            [&scope.project],
        )?;
        let predict = crate::store::open(&home, "predict", uid())?;
        for host in ["codex", "antigravity"] {
            let ag = host == "antigravity";
            let run = |event: &str, payload: &Value| {
                Turn {
                    home: &home,
                    user: &user,
                    host,
                    session: "fixture",
                    event,
                    cwd: workspace.to_owned(),
                    payload,
                    policy: "test",
                    disabled: false,
                }
                .run()
            };
            let count = || {
                predict.query_row("SELECT count(*) FROM episodes WHERE host=? AND json_extract(scores,'$.v3.origin')='request'",[host],|r|r.get::<_,i64>(0))
            };
            for (i, text) in ["Review in sample. No edits.\n", "Sample: find the caller"]
                .iter()
                .enumerate()
            {
                let mut payload = json!({"cwd":workspace,"prompt":text,"lastUserInput":format!("/plan {text}"),"workspacePaths":[workspace]});
                let event = if ag {
                    "PreInvocation"
                } else {
                    "UserPromptSubmit"
                };
                run(event, &payload)?;
                if ag {
                    run(event, &payload)?;
                }
                assert_eq!(count()?, i as i64 + 1);
                if i == 0 {
                    let raw: String = predict.query_row(
                        "SELECT scores FROM episodes WHERE host=? ORDER BY rowid DESC LIMIT 1",
                        [host],
                        |r| r.get(0),
                    )?;
                    assert_eq!(
                        serde_json::from_str::<Value>(&raw)?["v3"]["omit"],
                        json!(["edit"])
                    );
                }
                payload["tool_name"] = json!("Read");
                payload["tool_input"] = json!({"file_path":repo});
                payload["toolCall"] = json!({"name":"view_file","args":{"AbsolutePath":repo}});
                run("PostToolUse", &payload)?;
                run("Stop", &payload)?;
                assert!(predict.query_row(
                    "SELECT json_extract(body,'$.closed') FROM streams WHERE host=?",
                    [host],
                    |r| r.get::<_, bool>(0)
                )?);
            }
            let text = "Fix the typo";
            let event = if ag {
                "PreInvocation"
            } else {
                "UserPromptSubmit"
            };
            let mut payload = json!({"cwd":workspace,"prompt":text,"lastUserInput":text});
            run(event, &payload)?;
            let file = repo.join("sample.py");
            fs::write(&file, "x=1")?;
            payload["tool_name"] = json!("Write");
            payload["tool_input"] = json!({"file_path":file});
            payload["toolCall"] = json!({"name":"write_to_file","args":{"TargetFile":file}});
            run("PostToolUse", &payload)?;
            assert_eq!(count()?, 2);
            assert_eq!(predict.query_row("SELECT count(*) FROM episodes WHERE host=? AND action='edit' AND json_extract(scores,'$.v3.linked')=1 AND json_extract(scores,'$.v3.decision') IS NULL",[host],|r|r.get::<_,i64>(0))?,1);
        }
        let run = |payload: &Value| {
            Turn {
                home: &home,
                user: &user,
                host: "antigravity",
                session: "fixture-alt",
                event: "PostToolUse",
                cwd: workspace.to_owned(),
                payload,
                policy: "test",
                disabled: false,
            }
            .run()
        };
        let mut tool = json!({"name":"view_file","arguments":json!({"FilePath":repo.join("a.txt")}).to_string()});
        let count = || {
            predict.query_row(
                "SELECT count(*) FROM episodes WHERE json_extract(scores,'$.v3.route')='native'",
                [],
                |r| r.get::<_, i64>(0),
            )
        };
        let initial = count()?;
        run(&json!({"toolCall":tool}))?;
        assert_eq!(count()?, initial + 1);
        tool["args"] = json!({"Path":workspace});
        run(&json!({"toolCall":tool}))?;
        assert_eq!(count()?, initial + 1);
        let ag_event = |event, text: &str, num: u64| {
            Turn {
                home: &home,
                user: &user,
                host: "antigravity",
                session: "fresh",
                event,
                cwd: workspace.to_owned(),
                policy: "test",
                disabled: false,
                payload: &json!({"cwd":workspace,"invocationNum":num,"lastUserInput":text,
                  "toolCall":{"name":"view_file","args":{"AbsolutePath":repo.join("a.txt")}}}),
            }
            .run()
        };
        let linked = || {
            predict.query_row("SELECT count(*) FROM episodes WHERE host='antigravity' AND json_extract(scores,'$.v3.linked')=1",[],|r|r.get::<_,i64>(0))
        };
        let before = linked()?;
        for (text, num, delta) in [
            ("Review the code", 0, 1),
            ("Next task: find callers", 1, 1),
            ("Next task: find callers", 0, 2),
            ("Next task: find callers", 0, 2),
        ] {
            ag_event("PreInvocation", text, num)?;
            ag_event("PostToolUse", text, num)?;
            assert_eq!(linked()?, before + delta);
        }
        // An equally named managed checkout must suppress the guess.
        let other = user.join("Repos/sample");
        fs::create_dir_all(&other)?;
        init(&other)?;
        let second = crate::store::Scope::at(&other)?;
        db.execute(
            "INSERT INTO config(project,mode) VALUES(?,'managed')",
            [&second.project],
        )?;
        let payload = json!({"cwd":workspace});
        let turn = Turn {
            home: &home,
            user: &user,
            host: "codex",
            session: "ambiguous",
            event: "UserPromptSubmit",
            cwd: workspace.to_owned(),
            payload: &payload,
            policy: "test",
            disabled: false,
        };
        let send = |t: &str| turn.outside_request("ambiguous", t, t);
        assert!(!send("Review in sample"));
        assert!(send("Review in ~/Repos/sample"));
        assert!(send("sample: inspect sample/a.txt"));
        db.execute(
            "UPDATE config SET mode='off' WHERE project=?",
            [&scope.project],
        )?;
        assert!(!send("sample: inspect sample/a.txt"));
        db.execute("UPDATE config SET mode='off'", [])?;
        assert!(!send("Review in sample"));
        assert_eq!(
            db.query_row("SELECT count(*) FROM leases", [], |r| r.get::<_, i64>(0))?,
            0
        );
        Ok(())
    }
    #[test]
    fn literal_commands() {
        for (line, kind) in [
            ("ls -la /tmp", "inspect"),
            ("rg --files /tmp", "search"),
            ("rg symbol /tmp", "search"),
        ] {
            let (action, path, _) = shell(line, Some("/".into())).unwrap();
            assert_eq!(action, kind);
            assert_eq!(path, Path::new("/tmp").canonicalize().unwrap());
        }
        for bad in [
            "rg foo /tmp /",
            "rg --files /tmp && cat foo",
            "cd $HOME; cat file",
            "cd /tmp && cd /; cat file",
            "cat /dev/null /tmp/no",
            "cat $(pwd)",
            "git -C /tmp; cat foo",
        ] {
            assert!(shell(bad, Some("/".into())).is_none(), "{bad}")
        }
        assert_eq!(
            shell("git -C /tmp grep text", Some("/".into())).unwrap().0,
            "search"
        );
        assert_eq!(
            shell("set -e; cd '/tmp/a b' && go test ./...", Some("/".into()))
                .unwrap()
                .0,
            "attempt"
        );
    }
}
