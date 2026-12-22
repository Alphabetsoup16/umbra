//! Coordinate a turn. Prediction is best effort, outside the ownership transaction.
use crate::{Result, cli, navigation, store::*, writer};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    path::Path,
    time::{Duration, Instant},
};
fn focus(prompt: &str) -> Option<&'static str> {
    let lower = prompt.to_ascii_lowercase();
    [
        (
            "debug",
            "debug fix fail fails failing failed repair regression",
        ),
        ("compare", "similar reuse compare analogous"),
        ("verify", "test tests verify validate"),
        ("review", "review audit inspect"),
        ("implement", "implement build add refactor update"),
        ("locate", "locate find where caller callers definition"),
    ]
    .into_iter()
    .find(|(_, terms)| {
        lower
            .split(|c: char| !c.is_alphanumeric() && c != '_')
            .any(|word| terms.split_whitespace().any(|t| t == word))
    })
    .map(|p| p.0)
}
fn safe(p: &str) -> bool {
    p.len() <= 160
        && p.as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        && !p.split('/').any(|s| s == "..")
}
fn suggest(root: &Path, prompt: &str) -> Result<Value> {
    let Some(kind) = focus(prompt) else {
        return Ok(json!([]));
    };
    let lower = prompt.to_ascii_lowercase();
    if ["no tools", "do not run", "plan only", "no execution"]
        .iter()
        .any(|p| lower.contains(p))
    {
        return Ok(json!([]));
    }
    if crate::predict::learning::fully_named(prompt) {
        return Ok(json!([]));
    }
    let query = prompt
        .split(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '$'))
        .filter(|w| {
            w.len() >= 3
                && !w.as_bytes()[0].is_ascii_digit()
                && focus(w).is_none()
                && !navigation::STOP
                    .split_whitespace()
                    .chain(["please", "can", "you", "code", "implementation", "function"])
                    .any(|s| s.eq_ignore_ascii_case(w))
        })
        .take(6)
        .collect::<Vec<_>>()
        .join(" ");
    let mut opts = vec![query.as_str(), "--limit", "3"];
    if kind == "compare" {
        opts.push("--similar")
    }
    let data = navigation::scan_at(
        root,
        &opts,
        true,
        Some(Instant::now() + Duration::from_millis(140)),
    )?;
    Ok(json!(
        data["matches"]
            .as_array()
            .ok_or("missing results")?
            .iter()
            .filter_map(|r| {
                let p = r["path"].as_str()?;
                safe(p).then(|| format!("{p}:{}", r["line"]))
            })
            .collect::<Vec<_>>()
    ))
}
pub struct Event<'a> {
    pub home: &'a Path,
    pub user: &'a Path,
    pub policy: &'a str,
    pub host: &'a str,
    pub session: &'a str,
    pub name: &'a str,
}
impl Event<'_> {
    fn remember(
        &self,
        tx: &rusqlite::Transaction,
        s: &Scope,
        owner: &str,
        payload: &Value,
        hints: &Value,
        at: f64,
    ) -> Result<()> {
        let post = self.name == "PostToolUse";
        let kind = focus(payload["prompt"].as_str().unwrap_or(""));
        if !(post || matches!(self.name, "SessionStart" | "UserPromptSubmit") && kind.is_some()) {
            return Ok(());
        }
        let mut goal = kind.unwrap_or("edit").to_owned();
        let mut refs = json!({"files":[],"candidates":hints});
        if post {
            if let Some((prior,body))=tx.query_row("select kind,files from tasks where project=? and tree=? and branch=? and base=? and owner=? and seen between ? and ?",params![s.project,s.tree,s.branch,s.head,owner,at-86400.,at],|r|Ok((r.get::<_,String>(0)?,r.get::<_,String>(1)?))).optional()?{
 if kind.is_none(){goal=prior}
 let v:Value=serde_json::from_str(&body)?;
 if v.is_array(){refs["files"]=v}else{refs=v}
 }
            let files = refs["files"].as_array_mut().ok_or("files")?;
            for p in payload["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .take(8)
                .filter_map(Value::as_str)
            {
                if safe(p)
                    && !cli::excluded(p)
                    && navigation::source(p)
                    && !files.iter().any(|f| f == p)
                {
                    files.push(json!(p))
                }
            }
            files.drain(..files.len().saturating_sub(4));
            if files.is_empty() && kind.is_none() {
                return Ok(());
            }
        }
        tx.execute(
            "insert or replace into tasks values(?,?,?,?,?,?,?,?,?)",
            params![
                s.project,
                s.tree,
                s.branch,
                s.head,
                owner,
                self.host,
                goal,
                refs.to_string(),
                at
            ],
        )?;
        Ok(())
    }
    pub fn dispatch(&self, dir: &Path, data: Value, paths: &[&str]) -> Result<Value> {
        self.dispatch_in(Scope::at(dir)?, dir, data, paths)
    }
    pub(crate) fn dispatch_in(
        &self,
        s: Scope,
        dir: &Path,
        mut data: Value,
        paths: &[&str],
    ) -> Result<Value> {
        let Self {
            home,
            user,
            policy,
            host,
            session,
            name,
        } = *self;
        if session.is_empty()
            || !matches!(
                host,
                "codex" | "hermes" | "antigravity" | "human" | "claude"
            )
            || !matches!(
                name,
                "SessionStart"
                    | "UserPromptSubmit"
                    | "PreInvocation"
                    | "PreToolUse"
                    | "PostToolUse"
                    | "Stop"
            )
        {
            return Err("invalid event".into());
        }
        if !data.is_object()
            || data.get("prompt").is_some_and(|v| !v.is_string())
            || data.get("paths").is_some_and(|v| !v.is_array())
        {
            return Err("invalid context".into());
        }

        let mut db = open(home, "live", uid())?;
        let setting = mode(&db, &s.project)?;
        if setting == "off" {
            return Ok(json!({"mode":"off","guidance":""}));
        }
        let managed = setting == "managed";
        if !managed {
            // Advisory scopes may learn the turn boundary, never its
            // contents. The original timestamp still gates pause/forget.
            if data.as_object_mut().unwrap().remove("linked").is_some() {
                data["boundary_only"] = json!(true);
            }
        }
        data["assist"] = json!(
            managed
                && data["named"] != true
                && data["thread"] != true
                && (matches!(
                    (host, name),
                    ("codex" | "claude", "UserPromptSubmit") | ("antigravity", "SessionStart")
                ) || host == "antigravity" && name == "PreInvocation" && data["first"] == true)
        );
        data["shadow_managed"] = json!(managed);
        let prompt = data["prompt"].as_str().unwrap_or("");
        let signal = name == "PostToolUse" && data.get("signal").is_some();
        if signal || name == "PreInvocation" {
            let mut hint = None;
            if signal || host == "antigravity" && !prompt.is_empty() {
                hint = crate::predict::learning::observe(
                    home,
                    user,
                    policy,
                    &s,
                    host,
                    session,
                    if signal { "signal" } else { name },
                    &data,
                    &json!([]),
                    &Value::Null,
                )
                .ok()
                .flatten();
            }
            let mut result = json!({"mode":setting});
            if let Some(hint) = hint {
                result["hint"] = json!(hint);
            }
            return Ok(result);
        }
        let owner = digest(&[host, session])?;
        let hints = if name == "SessionStart" || managed && name == "UserPromptSubmit" {
            suggest(&s.root, prompt).unwrap_or_else(|_| json!([]))
        } else {
            json!([])
        };
        let edit = managed && name == "PreToolUse";
        let mut keys = BTreeSet::new();
        if edit {
            if paths.is_empty() {
                return Err("missing paths".into());
            }
            for p in paths {
                let Ok(k) = writer::key(&s.root, dir, p) else {
                    return Ok(
                        json!({"blocked":"Cannot safely claim these paths. Verify the checkout and file types."}),
                    );
                };
                keys.insert(k);
            }
        }
        let clean =
            edit && git(&s.root, &["status", "--porcelain", "--untracked-files=all"])?.is_empty();
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if mode(&tx, &s.project)? != setting {
            return Err("mode changed".into());
        }
        let at = now()?;
        if name == "SessionStart" {
            tx.execute("delete from tasks where seen<?", [at - 86400.])?;
            tx.execute("delete from sessions where project=? and seen<? and tree not in (select tree from leases)",params![s.project,at-86400.])?;
            tx.execute(
                "delete from jobs where project=? and state!='running' and seen<?",
                params![s.project, at - 86400.],
            )?;
        }
        let (blocked, overlap) = if edit {
            writer::reserve(&tx, &s, host, &owner, &keys, clean)?
        } else {
            if managed && matches!(name, "PostToolUse" | "UserPromptSubmit") {
                tx.execute("update leases set seen=? where project=? and tree=? and owner=? and branch=? and base=? and seen between ? and ?",params![at,s.project,s.tree,owner,s.branch,s.head,at-900.,at])?;
            }
            tx.execute(
                "insert or replace into sessions values(?,?,?,?,?,?,?,?)",
                params![
                    s.project,
                    s.tree,
                    owner,
                    host,
                    s.branch,
                    s.head,
                    if name == "Stop" { "idle" } else { "active" },
                    at
                ],
            )?;
            (None, 0)
        };
        let mut report = crate::status::report(home, &tx, &s, "status", host, &owner)?;
        report["blocked"] = json!(blocked);
        report["overlap"] = json!(overlap);
        if hints.as_array().is_some_and(|v| !v.is_empty()) {
            let guide = report["guidance"].as_str().unwrap_or("");
            let guide = guide
                .split(" Prior candidate locations")
                .next()
                .unwrap_or("");
            let i = guide.find(" Prior task host=").unwrap_or(guide.len());
            report["guidance"] = json!(format!(
                "{} Candidate locations (partial, local data only) {}.{}",
                &guide[..i],
                crate::encoding::canonical(&hints),
                &guide[i..]
            ));
        }
        self.remember(&tx, &s, &owner, &data, &hints, at)?;
        tx.commit()?;
        if blocked.is_some() {
            let _ = crate::predict::learning::denied(home, user, policy, &s);
        }
        if name != "PreToolUse"
            && let Ok(Some(hint)) = crate::predict::learning::observe(
                home,
                user,
                policy,
                &s,
                host,
                session,
                name,
                &data,
                &hints,
                &Value::Null,
            )
        {
            let existing = report["guidance"].as_str().unwrap_or("");
            report["guidance"] = json!(format!("{existing} {hint}"));
        }
        Ok(report)
    }
}
pub fn run(home: &Path, user: &Path, policy: &str, args: &[&str]) -> Result<Value> {
    let mut opts = args.iter().copied();
    let (mut host, mut session, mut context) = ("human", "", false);
    let mut free = vec![];
    while let Some(a) = opts.next() {
        match a {
            "--" => {
                free.extend(opts);
                break;
            }
            "--session" => session = opts.next().ok_or("session")?,
            "--host" => host = opts.next().ok_or("host")?,
            "--context" => context = true,
            _ if a.starts_with('-') => return Err("unknown event option".into()),
            _ => free.push(a),
        }
    }
    let data = if context {
        serde_json::from_slice(&crate::read_bounded(std::io::stdin(), 16384)?)?
    } else {
        json!({})
    };
    Event {
        home,
        user,
        policy,
        host,
        session,
        name: free.first().ok_or("event")?,
    }
    .dispatch(&std::env::current_dir()?, data, &free[1..])
}
pub fn receipt(home: &Path, user: &Path, policy: &str, args: &[&str], report: &Value) {
    let get = |flag: &str| args.windows(2).find(|p| p[0] == flag).map(|p| p[1]);
    let host = args
        .iter()
        .enumerate()
        .rev()
        .find_map(|(i, k)| {
            if *k == "--host" {
                args.get(i + 1).copied()
            } else {
                k.strip_prefix("--host=")
            }
        })
        .unwrap_or("human");
    let Some(executed) = crate::runner::Executed::from_report(report) else {
        // Followers received an existing result. Never feed this through step(),
        // even for a group containing a mixture of owned and joined jobs.
        if let Ok(scope) = Scope::at(Path::new(".")) {
            let _ = crate::predict::learning::reuse(home, user, policy, &scope, host, report);
        }
        return;
    };
    let report = executed.report();
    let thread = crate::lifecycle::observation::thread();
    let session = get("--session").unwrap_or_else(|| {
        if host == "codex" && std::env::var_os("CODEX_THREAD_ID").is_some() {
            thread.as_deref().unwrap_or("unknown-session")
        } else {
            ""
        }
    });
    if let Ok(s) = Scope::at(Path::new(".")) {
        let _ = crate::predict::learning::observe(
            home,
            user,
            policy,
            &s,
            host,
            session,
            "check",
            &json!({}),
            &json!([]),
            report,
        );
    }
}
