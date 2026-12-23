//! Per-turn state, edit provenance and checkpoints. Serialize state with legacy clients.
pub(crate) mod observation;
use crate::{
    Result,
    history::{drain, lock},
    recovery::{snapshot, uuid, working},
    store::{git, uid},
    transcript::Scrubber,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::FileExt,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

fn key(parts: &[&str]) -> String {
    format!("{:x}", Sha256::digest(parts.join("\0").as_bytes()))[..24].into()
}
fn timestamp() -> Result<String> {
    Ok(rusqlite::Connection::open_in_memory()?.query_row(
        "SELECT strftime('%Y-%m-%dT%H:%M:%fZ','now')",
        [],
        |r| r.get(0),
    )?)
}
fn read(home: &Path) -> Result<Value> {
    let path = home.join("session-state.json");
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({"sessions":{}})),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    if !m.is_file()
        || m.uid() != uid()
        || m.mode() & 0o077 != 0
        || m.nlink() != 1
        || m.len() > 32 * 1024 * 1024
    {
        return Err("invalid state".into());
    }
    let state: Value = serde_json::from_reader(file.take(32 * 1024 * 1024))?;
    if !state["sessions"].is_object() {
        return Err("inconsistent sessions".into());
    }
    Ok(state)
}
fn edit(home: &Path, change: impl FnOnce(&mut Value) -> Result<bool>) -> Result<()> {
    let _guard = lock(home, ".history.flock")?;
    let mut state = read(home)?;
    if !change(&mut state)? {
        return Ok(());
    }
    let path = home.join(format!("session-{}.tmp", uuid()?));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)?;
    let result = (|| -> Result<()> {
        let data = serde_json::to_vec(&state)?;
        if data.len() > 32 * 1024 * 1024 {
            return Err("session metadata too large".into());
        }
        file.write_all(&data)?;
        file.sync_all()?;
        fs::rename(&path, home.join("session-state.json"))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}
fn append(home: &Path, rows: &[Value]) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(home.join("spool.jsonl"))?;
    let m = file.metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.uid() != uid() || m.mode() & 0o022 != 0 {
        return Err("invalid spool".into());
    }
    let mut bytes = Vec::new();
    // The history lock covers both the boundary check and append.
    if m.len() > 0 {
        let mut last = [0];
        file.read_exact_at(&mut last, m.len() - 1)?;
        if last[0] != b'\n' {
            bytes.push(b'\n');
        }
    }
    for row in rows {
        serde_json::to_writer(&mut bytes, row)?;
        bytes.push(b'\n');
    }
    file.write_all(&bytes)?;
    Ok(())
}
fn sensitive(path: &str) -> bool {
    let name = path
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(name.as_str(), ".env" | "auth.json" | "mcp_config.json")
        || name.starts_with(".env.")
        || name.contains("credentials")
        || [".pem", ".key", ".crt"].iter().any(|s| name.ends_with(s))
}
fn relative(root: &Path, p: &Path) -> Option<String> {
    let absolute = p
        .canonicalize()
        .ok()
        .or_else(|| Some(p.parent()?.canonicalize().ok()?.join(p.file_name()?)))?;
    let path = absolute
        .strip_prefix(root)
        .ok()?
        .to_str()?
        .replace('\\', "/");
    if path.is_empty() || path.starts_with("..") || sensitive(&path) {
        None
    } else {
        Some(path)
    }
}
fn root(dir: &Path) -> Option<PathBuf> {
    PathBuf::from(git(dir, &["rev-parse", "--show-toplevel"]).ok()?)
        .canonicalize()
        .ok()
}
struct Repo {
    dir: PathBuf,
    canonical: PathBuf,
    head: String,
    branch: String,
}
impl Repo {
    fn new(dir: PathBuf) -> Self {
        let canonical = crate::store::canonical_repo_root(&dir).unwrap_or_else(|_| dir.clone());
        let head = git(&dir, &["rev-parse", "--verify", "HEAD"]).unwrap_or_default();
        let branch = git(&dir, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
        Self {
            dir,
            canonical,
            head,
            branch,
        }
    }
    fn name(&self) -> &str {
        self.canonical
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
    }
    fn path(&self) -> &str {
        self.dir.to_str().unwrap_or_default()
    }
}
pub struct Turn<'a> {
    pub home: &'a Path,
    pub host: &'a str,
    pub session: &'a str,
    pub event: &'a str,
    pub payload: &'a Value,
    pub cwd: PathBuf,
    pub user: &'a Path,
    pub policy: &'a str,
    pub disabled: bool,
}
impl Turn<'_> {
    fn notify(&self, root: &Path, actor: &str, data: Value) -> Value {
        if self.disabled || actor == "unknown-session" {
            return json!({});
        }
        crate::event::Event {
            home: self.home,
            user: self.user,
            policy: self.policy,
            host: self.host,
            session: actor,
            name: self.event,
        }
        .dispatch(root, data, &[])
        .unwrap_or_else(
            |_| json!({"guidance":"Umbra coordination unavailable. Check status before editing."}),
        )
    }
    fn entry(
        &self,
        repo: &Repo,
        path: &str,
        prompt: &str,
        now: &str,
        turn: Option<i64>,
        cleaner: &Scrubber,
    ) -> Value {
        let ag = self.host == "antigravity";
        let (tool, step) = if turn.is_some() {
            ("turn_diff", -1)
        } else {
            (
                if ag {
                    &self.payload["toolCall"]["name"]
                } else {
                    &self.payload["tool_name"]
                }
                .as_str()
                .unwrap_or("unknown"),
                self.payload["stepIdx"].as_i64().unwrap_or(-1),
            )
        };
        let id = if let Some(num) = turn {
            key(&[
                self.host,
                self.session,
                tool,
                repo.path(),
                &num.to_string(),
                path,
            ])
        } else {
            key(&[
                self.host,
                self.session,
                &step.to_string(),
                tool,
                repo.path(),
                path,
                now,
            ])
        };
        let diff = if repo.head.is_empty() {
            String::new()
        } else {
            git(
                &repo.dir,
                &[
                    "--literal-pathspecs",
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "-U0",
                    "--",
                    path,
                ],
            )
            .unwrap_or_default()
        };
        let hunks = diff
            .lines()
            .filter(|l| l.starts_with("@@"))
            .collect::<Vec<_>>()
            .join(" | ");
        json!({"type":"provenance","id":id,"harness":self.host,"repo_root":repo.canonical,"repo_name":repo.name(),"file_path":path,"tool_name":tool,"git_branch":repo.branch,"git_head":repo.head,"hunk_headers":cleaner.clean(&hunks,300),"session_id":self.session,"step_idx":step,"transcript_path":self.transcript(),"prompt_excerpt":prompt,"created_at":now})
    }
    fn transcript(&self) -> &str {
        self.payload[if self.host == "antigravity" {
            "transcriptPath"
        } else {
            "transcript_path"
        }]
        .as_str()
        .unwrap_or_default()
    }
    fn checkpoint(
        &self,
        repo: &Repo,
        prompt: &str,
        previous: Option<&Value>,
        cleaner: &Scrubber,
    ) -> Result<()> {
        if repo.head.is_empty() {
            return Ok(());
        }
        let tree = working(&repo.dir)?;
        let name = format!("{}:{}:{}", self.host, self.session, repo.path());
        edit(self.home, |state| {
            let prev = &state["checkpoints"][&name];
            if prev["treeSha"] == tree {
                return Ok(false);
            }
            let turn = prev["turnNum"]
                .as_i64()
                .unwrap_or(-1)
                .checked_add(1)
                .ok_or("turn overflow")?;
            let base = prev["treeSha"]
                .as_str()
                .filter(|x| x.len() >= 40 && x.bytes().all(|b| b.is_ascii_hexdigit()))
                .unwrap_or(&repo.head);
            let changes = git(&repo.dir, &["diff", "--name-only", "-z", base, &tree, "--"])
                .unwrap_or_default();
            let changed: Vec<_> = changes
                .split_terminator('\0')
                .filter(|p| !sensitive(p))
                .collect();
            let (name_ref, commit) = snapshot(&repo.dir, &tree, &repo.head, false)?;
            let now = timestamp()?;
            let mut rows = vec![
                json!({"type":"checkpoint","id":key(&[&name_ref]),"harness":self.host,"repo_root":repo.canonical,"repo_name":repo.name(),"session_id":self.session,"turn_num":turn,"git_ref":name_ref,"tree_sha":tree,"commit_sha":commit,"base_head":repo.head,"git_branch":repo.branch,"changed_files":changed.join(", "),"prompt_excerpt":prompt,"transcript_path":self.transcript(),"created_at":now}),
            ];
            if let Some(prior) = previous {
                for path in changed {
                    if prior
                        .as_array()
                        .is_some_and(|v| v.iter().any(|p| p == path))
                    {
                        continue;
                    }
                    rows.push(self.entry(repo, path, prompt, &now, Some(turn), cleaner))
                }
            }
            append(self.home, &rows)?;
            state["checkpoints"][&name] = json!({"turnNum":turn,"treeSha":tree,"commitSha":commit,"gitRef":name_ref,"repoRoot":repo.canonical,"updatedAt":now});
            Ok(true)
        })
    }
    fn post(&self, k: &str, session: &Value, prompt: &str, cleaner: &Scrubber) -> Result<()> {
        let paths = crate::hooks::edited(self.host, self.payload)?;
        if paths.is_empty() {
            return Ok(());
        }
        let mut groups: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
        for raw in paths {
            if self.projectless() && !Path::new(&raw).is_absolute() {
                continue;
            }
            let abs = self.cwd.join(raw);
            let dir = abs
                .parent()
                .and_then(root)
                .or_else(|| root(&self.cwd))
                .unwrap_or_else(|| self.cwd.clone());
            if let Some(name) = relative(&dir, &abs) {
                groups.entry(dir).or_default().insert(name);
            }
        }
        let call = self.payload["toolCall"]["id"].as_str().filter(|id| {
            self.host == "antigravity"
                && !matches!(self.session, "" | "unknown-session")
                && !id.is_empty()
                && id.len() <= 128
        });
        let mut events = Vec::new();
        let now = timestamp()?;
        use observation::ToolStatus;
        let status = if matches!(self.host, "codex" | "antigravity") {
            self.tool_status()
        } else {
            ToolStatus::Completed { confirmed: false }
        };
        let single = groups.len() == 1
            && !self.multi()
            && self.payload["agent_id"].is_null()
            && matches!(self.host, "codex" | "antigravity");
        let mut link = json!({});
        if matches!(status, ToolStatus::Completed { .. })
            && self.payload["agent_id"].is_null()
            && session["pendingRead"].is_object()
        {
            let unique = (groups.len() == 1).then(|| groups.keys().next().map(|d| d.as_path()));
            if self.take(self.session, unique, &mut link).is_err() {
                link = json!({});
            }
        }
        for (dir, names) in &groups {
            let repo = Repo::new(dir.clone());
            if !repo.head.is_empty() {
                let visible: Vec<_> = names.iter().filter(|p| p.len() <= 160).take(8).collect();
                let mut data = std::mem::replace(&mut link, json!({}));
                data["prompt"] = json!(if self.host == "antigravity" {
                    prompt
                } else {
                    ""
                });
                // A prompt echo is metadata, never evidence of a second request.
                if let Some(call) = call {
                    data["call_id"] = json!(call);
                }
                // Keep writer bookkeeping even when a tool failed. Never grade
                // an attempted edit or spend a request link on that attempt.
                match status {
                    ToolStatus::Completed { confirmed } if single => {
                        self.record_reply(&mut data, confirmed)
                    }
                    ToolStatus::Completed { .. } => (),
                    ToolStatus::Failed if single => data["tool_error"] = json!(true),
                    _ => data["skip_observation"] = json!(true),
                }
                data["paths"] = json!(visible);
                self.notify(dir, self.session, data);
            }
            for path in names {
                events.push(self.entry(&repo, path, prompt, &now, None, cleaner))
            }
        }
        edit(self.home, |state| {
            let current = &mut state["sessions"][k];
            if let Some(id) = call {
                let tag = json!(key(&[id]));
                let mut recent = current["editCalls"].as_array().cloned().unwrap_or_default();
                if recent.contains(&tag) {
                    return Ok(false);
                }
                recent.push(tag);
                if recent.len() > 8 {
                    recent.remove(0);
                }
                current["editCalls"] = json!(recent);
            }
            append(self.home, &events)?;
            if current["turnId"] != session["turnId"] {
                return Ok(false);
            }
            for (dir, names) in groups {
                let dir = dir.to_str().ok_or("invalid root")?;
                if current["turnRepos"].is_null() {
                    current["turnRepos"] = json!([])
                }
                let repos = current["turnRepos"].as_array_mut().ok_or("invalid repos")?;
                if !repos.iter().any(|p| p == dir) {
                    repos.push(json!(dir))
                }
                let saved = &mut current["turnSpooledByRepo"][dir];
                if saved.is_null() {
                    *saved = json!([])
                }
                let files = saved.as_array_mut().ok_or("files")?;
                for name in names {
                    if !files.iter().any(|p| p == &name) {
                        files.push(json!(name))
                    }
                }
            }
            current["revision"] = json!(
                current["revision"]
                    .as_u64()
                    .unwrap_or_default()
                    .saturating_add(1)
            );
            current["updatedAt"] = json!(now);
            Ok(true)
        })
    }
    fn start(&self, info: &Repo, prompt: &str, cleaner: &Scrubber) -> Result<Value> {
        self.checkpoint(info, prompt, None, cleaner)?;
        let p = self.payload;
        let multi = p["workspacePaths"]
            .as_array()
            .is_some_and(|paths| paths.len() > 1);
        let mut hints = Vec::new();
        if !multi && (p["cwd"].is_string() || p["workspacePaths"][0].is_string()) {
            let inside = [p["cwd"].as_str(), p["workspacePaths"][0].as_str()]
                .into_iter()
                .flatten()
                .all(|name| {
                    Path::new(name).is_absolute()
                        && Path::new(name)
                            .canonicalize()
                            .is_ok_and(|d| d.starts_with(&info.dir))
                });
            if inside
                && let Ok(rows) = crate::lessons::run(self.home, "recall", &["--repo", info.path()])
            {
                let tips = rows
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|r| r["tip"].as_str())
                    .collect::<Vec<_>>();
                if !tips.is_empty() {
                    hints.push(format!(
                        "Umbra project reminders (advisory only, verify before use). {}",
                        tips.join(" ")
                    ))
                }
            }
            if !info.head.is_empty() {
                let report = self.notify(
                    &info.dir,
                    self.session,
                    json!({"prompt":if self.host=="antigravity" && self.same_workspace(&info.dir) && p["rootConversationId"].as_str().is_none_or(|v|v==self.session) && p["lastUserInput"].is_string(){prompt}else{""}}),
                );
                if let Some(guide) = report["guidance"].as_str().filter(|g| !g.is_empty()) {
                    hints.push(guide.to_owned())
                }
            }
        }
        if hints.is_empty() {
            return Ok(json!({}));
        }
        if self.host == "antigravity" {
            return Ok(
                json!({"injectSteps":hints.iter().map(|h|json!({"systemMessage":{"systemMessage":h}})).collect::<Vec<_>>()}),
            );
        }
        Ok(
            json!({"hookSpecificOutput":{"hookEventName":"SessionStart","additionalContext":hints.join(" ").trim()}}),
        )
    }
    pub fn run(&self) -> Result<Value> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(self.home)?;
        let m = self.home.symlink_metadata()?;
        if !m.is_dir() || m.uid() != uid() || m.mode() & 0o022 != 0 {
            return Err("invalid home".into());
        }
        let mut output = json!({});
        if self.intercept(&mut output)? {
            return Ok(output);
        }
        let actor = self.request_actor();
        let k = format!("{}:{}", self.host, actor);
        // Keep a Stop behind any in-flight edit for this actor. Fixed stripes
        // avoid unbounded session files and leave unrelated readers alone.
        let _turn = if matches!(
            self.event,
            "PostToolUse" | "Stop" | "UserPromptSubmit" | "PreInvocation"
        ) {
            Some(lock(
                self.home,
                &format!(".turn-{}.flock", &key(&[&k])[..1]),
            )?)
        } else {
            None
        };
        let state = read(self.home)?;
        let session = &state["sessions"][&k];
        let ag = self.host == "antigravity";
        let p = self.payload;
        let raw = if ag {
            p["lastUserInput"].as_str()
        } else {
            p["prompt"]
                .as_str()
                .or_else(|| p["user_prompt"].as_str())
                .or_else(|| {
                    (self.event != "UserPromptSubmit")
                        .then(|| session["lastPrompt"].as_str())
                        .flatten()
                })
        }
        .unwrap_or_default();
        // Codex Desktop may request a follow-up suggestion in a separate
        // session. It explicitly disclaims human authorship. Never arm a
        // marker, remember its task, or displace a pending human turn.
        if self.host == "codex"
            && self.event == "UserPromptSubmit"
            && raw
                .trim_start()
                .starts_with("This is an app-generated request for a suggested next user message.")
        {
            return Ok(output);
        }
        let cleaner = Scrubber::new()?;
        let prompt = cleaner.clean(raw, 240);
        if self.event == "UserPromptSubmit" && prompt.trim().is_empty() {
            // A missing submission must neither replay nor re-arm the previous prompt.
            edit(self.home, |state| {
                let Some(session) = state["sessions"][&k].as_object_mut() else {
                    return Ok(false);
                };
                session.remove("pendingRead");
                session.remove("lastPrompt");
                Ok(true)
            })?;
            return Ok(output);
        }
        match self.event {
            "SessionStart" => {
                if let Some(dir) = root(&self.cwd) {
                    return self.start(&Repo::new(dir), &prompt, &cleaner);
                }
            }
            "UserPromptSubmit" => {
                let mut pending = Value::Null;
                let report = if let Some(dir) = root(&self.cwd) {
                    if actor != self.session
                        && p["prompt"]
                            .as_str()
                            .or_else(|| p["user_prompt"].as_str())
                            .is_some_and(|v| !v.trim().is_empty())
                    {
                        // Thread fallback is for prediction only, never writer ownership or guidance.
                        self.observe_thread(&dir, &actor, &prompt);
                        json!({})
                    } else {
                        self.notify(&dir, self.session, json!({"prompt":prompt}))
                    }
                } else {
                    if (p["prompt"].is_string() || p["user_prompt"].is_string())
                        && !self.outside_request(&actor, raw, &prompt)
                    {
                        pending = self.marker(&actor, raw, &prompt)?;
                        self.diagnostic(if pending.is_null() {
                            "unverified_origin"
                        } else {
                            "deferred"
                        });
                    }
                    json!({})
                };
                edit(self.home, |current| {
                    current["sessions"][&k] = json!({"turnId":uuid()?,"lastPrompt":prompt,"turnRepos":[],"turnSpooledByRepo":{},"updatedAt":timestamp()?});
                    if !pending.is_null() {
                        current["sessions"][&k]["pendingRead"] = pending
                    }
                    Ok(true)
                })?;
                if report["mode"] == "managed" && report["guidance"].is_string() {
                    return Ok(
                        json!({"hookSpecificOutput":{"hookEventName":self.event,"additionalContext":report["guidance"]}}),
                    );
                }
            }
            "PostToolUse" => self.post(&k, session, &prompt, &cleaner)?,
            "Stop" => {
                let mut roots: BTreeSet<PathBuf> = session["turnRepos"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|s| s.as_str().map(PathBuf::from))
                    .collect();
                if !self.projectless()
                    && let Some(dir) = root(&self.cwd)
                {
                    roots.insert(dir);
                } else if roots.is_empty() {
                    // Close a prediction-only route without checkpointing a named checkout.
                    let original = if ag {
                        raw
                    } else {
                        session["lastPrompt"].as_str().unwrap_or("")
                    };
                    self.outside_request(&actor, original, &prompt);
                }
                // A session total cannot be attributed to several checkouts.
                let usage = if roots.len() == 1
                    && !self.multi()
                    && p["agent_id"].is_null()
                    && roots.first() == root(&self.cwd).as_ref()
                    && matches!(self.host, "codex" | "antigravity")
                {
                    p.get("turn_usage")
                } else {
                    None
                };
                for dir in roots {
                    if !dir.is_absolute() || root(&dir).as_ref() != Some(&dir) {
                        continue;
                    }
                    self.notify(&dir, self.session, json!({"turn_usage":usage}));
                    let info = Repo::new(dir);
                    self.checkpoint(
                        &info,
                        &prompt,
                        Some(&session["turnSpooledByRepo"][info.path()]),
                        &cleaner,
                    )?;
                }
                edit(self.home, |current| {
                    let row = &mut current["sessions"][&k];
                    if row.is_null()
                        || row["turnId"] != session["turnId"]
                        || row["revision"] != session["revision"]
                    {
                        return Ok(false);
                    }
                    if let Some(obj) = row.as_object_mut() {
                        obj.remove("editCalls");
                        obj.remove("pendingRead");
                        obj.remove("readConsumed");
                    }
                    row["turnRepos"] = json!([]);
                    row["turnSpooledByRepo"] = json!({});
                    Ok(true)
                })?;
                drain(self.home)?;
                if ag {
                    return Ok(json!({"decision":"stop"}));
                }
            }
            _ => (),
        }
        Ok(json!({}))
    }
}
