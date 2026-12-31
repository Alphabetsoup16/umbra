//! Explicit shadow preview. Exposing a forecast must exclude it from blind evaluation.
mod compact;
mod followup;
pub(crate) mod learning;
pub(crate) mod preferences;
pub(crate) mod reports;
use crate::store::prediction::{CAP, usage};
use crate::{Result, store::*};
use blake2::{
    Blake2bMac,
    digest::{Mac, consts::U16},
};
pub(crate) use compact::focus;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::Path;

pub fn token(key: &[u8], values: &[&str]) -> Result<Vec<u8>> {
    let mut mac = Blake2bMac::<U16>::new_from_slice(key).map_err(|_| "salt")?;
    mac.update(packed(values)?.as_bytes());
    Ok(mac.finalize().into_bytes().to_vec())
}
pub(crate) fn excluded(home: &Path, user: &Path, policy: &str, root: &Path) -> bool {
    let lab = root
        .strip_prefix(user.join("Repos"))
        .ok()
        .and_then(|p| p.iter().nth(1))
        .is_some_and(|n| matches!(n.to_str(), Some("labs" | "hermes-lab" | "benchmarks")));
    let personal = user.join(".local/share/umbra");
    policy == "off"
        || ((lab || policy == "test")
            && (home == personal
                || home.canonicalize().unwrap_or_else(|_| home.to_owned())
                    == personal.canonicalize().unwrap_or(personal)))
}

// Only unbound hook diagnostics. Seven UTC buckets, fixed vocabulary,
// no project, session, request digest or user-supplied strings.
pub(crate) fn intake(
    home: &Path,
    host: &str,
    reason: &'static str,
    source: Option<&'static str>,
) -> Result<()> {
    let mut db = open(home, "predict", uid())?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if tx.query_row("SELECT paused FROM meta", [], |r| r.get::<_, bool>(0))? {
        return Ok(());
    }
    let day = now()? as i64 / 86400;
    tx.execute_batch(
        "CREATE TABLE IF NOT EXISTS intake(day INTEGER,host TEXT,reason TEXT,n INTEGER,
        PRIMARY KEY(day,host,reason)) WITHOUT ROWID",
    )?;
    tx.execute(
        "DELETE FROM intake WHERE day NOT BETWEEN ? AND ?",
        [day - 6, day],
    )?;
    tx.execute(
        "INSERT INTO intake VALUES(?,?,?,1) ON CONFLICT(day,host,reason)
        DO UPDATE SET n=n+1",
        params![
            day,
            host,
            source.map_or_else(|| reason.to_owned(), |s| format!("{reason}:{s}"))
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub(crate) fn configure_project(home: &Path, setting: &str) -> Result<serde_json::Value> {
    let s = Scope::at(Path::new("."))?;
    apply_policy(home, &s, setting).map_err(|err| {
        let state = policy_snapshot(home, &s);
        Box::new(PolicyFailure {
            state,
            reason: err.to_string(),
        }) as Box<dyn std::error::Error>
    })
}

#[derive(Debug)]
pub(crate) struct PolicyFailure {
    pub state: Value,
    reason: String,
}
impl std::fmt::Display for PolicyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}. Last readable state (null means unknown) {}. Inspect umbra status and retry the intended operation. Revoked consent is never restored automatically.",
            self.reason, self.state
        )
    }
}
impl std::error::Error for PolicyFailure {}

// Reopen after rollback. A failure in one store must not mask the other.
// These are independent snapshots, never a claim of cross-store atomicity.
fn policy_snapshot(home: &Path, s: &Scope) -> Value {
    let mut state = json!({"mode":null,"test_grants_current":null,"source_context":null});
    if let Ok(Some(mut live)) = read_only(home, "live")
        && let Ok(tx) = live.transaction()
    {
        state["mode"] = json!(mode(&tx, &s.project).ok());
        state["test_grants_current"] = json!(crate::grants::profiles(&tx, s).ok().map(|(_, a)| a));
    }
    let consent = || -> Result<bool> {
        let Some(mut db) = read_only(home, "predict")? else {
            return Ok(false);
        };
        let tx = db.transaction()?;
        let salt: Vec<u8> = tx.query_row("SELECT salt FROM meta", [], |r| r.get(0))?;
        context_allowed(&tx, &token(&salt, &[&s.project])?)
    };
    state["source_context"] = json!(consent().ok());
    state
}

fn apply_policy(home: &Path, s: &Scope, setting: &str) -> Result<Value> {
    let mut live = open(home, "live", uid())?;
    let db = live.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    write_policy(home, &db, &s.project, setting)?;
    db.commit()?;
    Ok(serde_json::json!({"mode":setting}))
}

// Serialize the entire review against opt-outs and concurrent grants.
pub(crate) fn manage_reviewed(home: &Path, projects: &[(&str, bool)]) -> Result<()> {
    let mut live = open(home, "live", uid())?;
    let db = live.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut pending = Vec::new();
    for &(id, recent) in projects {
        let policy: Option<String> = db
            .query_row("SELECT mode FROM config WHERE project=?", [id], |row| {
                row.get(0)
            })
            .optional()?;
        match policy.as_deref() {
            Some("managed") => continue,
            None => pending.push(id),
            Some("advisory") if !recent => pending.push(id),
            _ => return Err("Project policy changed. Review setup again.".into()),
        }
    }
    for id in pending {
        write_policy(home, &db, id, "managed")?;
    }
    db.commit()?;
    Ok(())
}

fn write_policy(
    home: &Path,
    db: &rusqlite::Connection,
    project: &str,
    setting: &str,
) -> Result<()> {
    // Grant creation takes the same lock first. Re-entry also clears dormant older grants.
    if setting != "managed" || mode(db, project)? != "managed" {
        revoke_project_context(home, project)?;
    }
    // Mode changes revoke all test grants, including re-selecting the same mode.
    db.execute(
        "INSERT OR REPLACE INTO config VALUES(?,?,NULL)",
        params![project, setting],
    )?;
    Ok(())
}

// Regranting must not revive a pre-revocation read or an open probe.
fn revoke_context(db: &rusqlite::Connection, project: Option<&[u8]>) -> Result<()> {
    db.execute(
        "DELETE FROM context_grants WHERE ?1 IS NULL OR project=?1",
        [project],
    )?;
    db.execute("UPDATE streams SET body=json_remove(body,'$.evidence','$.recent_reads')
                WHERE (?1 IS NULL OR project=?1) AND
                (json_type(body,'$.evidence') IS NOT NULL OR json_type(body,'$.recent_reads') IS NOT NULL)",[project])?;
    Ok(())
}

fn revoke_project_context(home: &Path, project: &str) -> Result<()> {
    if home.join("predict/state.sqlite").try_exists()? {
        let mut db = open(home, "predict", uid())?;
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.table_exists(None, "context_grants")? {
            let salt: Vec<u8> = tx.query_row("SELECT salt FROM meta", [], |r| r.get(0))?;
            revoke_context(&tx, Some(&token(&salt, &[project])?))?;
        }
        tx.commit()?;
    }
    Ok(())
}

fn context_allowed(db: &rusqlite::Connection, project: &[u8]) -> Result<bool> {
    Ok(db.table_exists(None, "context_grants")?
        && db.query_row(
            "SELECT EXISTS(SELECT 1 FROM context_grants WHERE project=?)",
            [project],
            |r| r.get(0),
        )?)
}

pub fn inspect(user: &Path, home: &Path, category: &str, view: &str) -> Result<Value> {
    let why = view == "--why";
    let s = Scope::at(Path::new("."))?;
    if excluded(home, user, category, &s.root) {
        if view == "--preferences" {
            let db = open(home, "live", uid())?;
            return Ok(
                json!({"mode":"excluded","limit_bytes":CAP,"automatic_promotion":false,"project_requirements":{"coordination":mode(&db,&s.project)?,"current_test_grants":crate::grants::profiles(&db,&s)?.1}}),
            );
        }
        return Ok(json!({"mode":"excluded","limit_bytes":CAP,"automatic_promotion":false}));
    }
    if view == "--progress" && !home.join("predict/state.sqlite").try_exists()? {
        return Ok(json!({"state":"new"}));
    }
    let owner = uid();
    let live = open(home, "live", owner)?;
    if view == "--context-on" {
        live.execute_batch("BEGIN IMMEDIATE")?;
    }
    let coordination = mode(&live, &s.project)?;
    let approved = if view == "--preferences" {
        crate::grants::profiles(&live, &s)?.1
    } else {
        vec![]
    };
    // Hold the coordination lock through grant commit only. Closing releases it.
    let _grant_guard = (view == "--context-on").then_some(live);
    let enabled = coordination != "off";
    let mut db = open(home, "predict", owner)?;
    // Preview and --why can expose forecasts. Only these reports are passive.
    let tx = if matches!(
        view,
        "--stats" | "--summary" | "--progress" | "--preferences" | "--readiness" | "--replay"
    ) {
        db.execute_batch("PRAGMA query_only=ON")?;
        db.transaction()?
    } else {
        db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?
    };
    let (salt, mut paused): (Vec<u8>, bool) =
        tx.query_row("SELECT salt,paused FROM meta", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    let project = token(&salt, &[&s.project])?;
    if view == "--summary" {
        if !enabled || paused {
            return Err("inactive".into());
        }
        tx.commit()?;
        return crate::predict::reports::report(&db, &project, now()? as i64, view);
    }
    let scope = token(&project, &[&s.tree, &s.branch, &s.head])?;
    if matches!(view, "--context-on" | "--context-off") {
        if view == "--context-on" {
            if paused || coordination != "managed" {
                return Err("Context requires active Predict and a managed project".into());
            }
            tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS context_grants(project BLOB PRIMARY KEY) WITHOUT ROWID",
            )?;
            tx.execute("INSERT OR IGNORE INTO context_grants VALUES(?)", [&project])?;
        } else if tx.table_exists(None, "context_grants")? {
            revoke_context(&tx, Some(&project))?;
        }
        let allowed = context_allowed(&tx, &project)?;
        tx.commit()?;
        return Ok(json!({"source_context":allowed,"scope":"project"}));
    }
    if matches!(view, "--shadow" | "--off") && tx.table_exists(None, "context_grants")? {
        revoke_context(&tx, None)?;
    }
    let control = matches!(view, "--off" | "--auto" | "--shadow" | "--forget");
    if control {
        // Invalidate outside-repo requests before changing collection or forgetting.
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS link_boundary(id INTEGER PRIMARY KEY, at INTEGER)",
        )?;
        let at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_millis() as i64;
        tx.execute("INSERT OR REPLACE INTO link_boundary VALUES(1,?)", [at])?;
        if matches!(view, "--forget" | "--off") && tx.table_exists(None, "intake")? {
            tx.execute("DELETE FROM intake", [])?;
        }
        if view == "--forget" {
            for table in [
                "context_grants",
                "streams",
                "episodes",
                "patterns",
                "delivery",
                "research",
                "predictor",
            ] {
                if tx.table_exists(None, table)? {
                    tx.execute(&format!("DELETE FROM {table} WHERE project=?"), [&project])?;
                }
            }
        } else {
            paused = view == "--off";
            if paused {
                tx.execute("DELETE FROM streams", [])?;
            }
            if !paused {
                prediction::configure(&tx, view == "--auto")?;
            }
            tx.execute("UPDATE meta SET paused=?", [paused])?;
        }
    }
    let mut result = json!({"mode":if enabled&&!paused{"shadow"}else{"off"},"limit_bytes":CAP});
    if matches!(
        view,
        "--stats" | "--readiness" | "--progress" | "--auto" | "--off" | "--shadow"
    ) {
        let active = enabled && !paused;
        if view == "--stats" && active && tx.table_exists(None, "intake")? {
            let day = now()? as i64 / 86400;
            let mut q = tx.prepare("SELECT host,reason,sum(n) FROM intake WHERE day BETWEEN ? AND ? GROUP BY host,reason")?;
            let mut rows = q.query([day - 6, day])?;
            while let Some(row) = rows.next()? {
                let host = row.get::<_, String>(0)?;
                let reason = row.get::<_, String>(1)?;
                let count = row.get::<_, i64>(2)?;
                let mut add = |group: &str, key: &str| {
                    let value = &mut result[group][&host][key];
                    *value = json!(value.as_i64().unwrap_or_default().saturating_add(count));
                };
                if let Some((event, source)) = reason.split_once(':') {
                    add("unbound_sources_global", source);
                    add("unbound_intake_global", event);
                } else {
                    add("unbound_intake_global", &reason);
                }
            }
        }
        let auto = crate::predict::learning::assist::enabled(&tx)?;
        let managed = coordination == "managed";
        let mut hosts = json!({});
        let at = now()? as i64;
        let mut qualified = 0;
        if active && managed && tx.table_exists(None, "assistance")? {
            for host in ["codex", "antigravity", "claude"] {
                let goals =
                    crate::predict::learning::assist::History::load(&tx, &project, host, at)?
                        .report(at);
                if let Some(map) = goals.as_object().filter(|m| !m.is_empty()) {
                    qualified += map.values().filter(|g| g["state"] == "qualified").count();
                    hosts[host] = goals;
                }
            }
        }
        let state = if !active {
            "off"
        } else if !auto {
            "shadow"
        } else if !managed {
            "advisory"
        } else if qualified > 0 {
            "assisting"
        } else {
            "learning"
        };
        result["assistance"] =
            json!({"state":state,"automatic":auto,"qualified":qualified,"by_host":hosts});
        if active && managed && context_allowed(&tx, &project)? {
            result["assistance"]["source_context"] = json!(true);
            result["mode"] = json!("assisting");
        }
        if state == "assisting" {
            result["mode"] = json!("assisting");
        }
        if view == "--progress" {
            let mut progress = result["assistance"].take();
            if active {
                progress["recent"] = reports::recent(&tx, &project, at)?;
            }
            return Ok(progress);
        }
    }
    if matches!(view, "--stats" | "--readiness" | "--replay" | "--research") {
        tx.commit()?;
        let fields = if view == "--research" && (!enabled || paused) {
            json!({"version":1,"status":"disabled","automatic_promotion":false})
        } else {
            crate::predict::reports::report(&db, &project, now()? as i64, view)?
        };
        result
            .as_object_mut()
            .ok_or("report")?
            .extend(fields.as_object().ok_or("report fields")?.clone());
        result["storage_bytes"] = json!(usage(home, owner)?);
        return Ok(result);
    }
    let mut preview = None;
    if view == "--forget" {
        result["forgotten"] = json!(true);
        result["scope"] = json!("project_including_linked_worktrees");
    }
    if view == "--preferences" {
        result["project_requirements"] =
            json!({"coordination":coordination,"current_test_grants":approved});
        let report = preferences(&tx, &project, now()? as i64)?;
        result
            .as_object_mut()
            .ok_or("report")?
            .extend(report.as_object().ok_or("signals")?.clone());
    } else if !control && enabled && !paused {
        let at = now()? as i64;
        let row=tx.query_row("SELECT host,seen,body,actor FROM streams WHERE scope=? AND seen BETWEEN ? AND ? ORDER BY seen DESC,rowid DESC LIMIT 1",params![scope,at-3600,at],|r|Ok((r.get::<_,String>(0)?,r.get::<_,i64>(1)?,r.get::<_,String>(2)?,r.get::<_,String>(3)?))).optional()?;
        if let Some((host, seen, raw, actor)) = row {
            let data: Value = serde_json::from_str(&raw)?;
            let age = at - seen;
            let mut active = json!({});
            let mut basis = json!({});
            for (key, v) in data["picks"].as_object().ok_or("missing picks")? {
                let (_, _, horizon) = crate::predict::learning::WINDOWS
                    .into_iter()
                    .find(|(name, _, _)| name == key)
                    .ok_or("unknown horizon")?;
                if age <= horizon {
                    active[key] = v.clone();
                    if why {
                        let name = v.as_str().ok_or("action")?;
                        basis[name] = data["why"][name].clone();
                    }
                }
            }
            result["host"] = json!(host);
            result["age_seconds"] = json!(age);
            result["forecast"] = active;
            for (field, key) in [
                ("goal", "goal"),
                ("outstanding", "gaps"),
                ("closed", "closed"),
                ("profile_hint", "profile"),
                ("last_check", "observed_check"),
            ] {
                result[field] = data.get(key).ok_or("missing field")?.clone();
            }
            result["authority"] = json!("observation only");
            result["branches"] = if age <= 300 && data["closed"] == false {
                data.get("branches").cloned().unwrap_or(json!([]))
            } else {
                json!([])
            };
            result["prepared"] = json!([]);
            if why {
                result["basis"] = basis;
                result["recent"] = data["seq"].clone();
                result["suppressed"] = data.get("omit").cloned().unwrap_or(json!([]));
            }
            // Preserve insertion order of refs, which participates in ranking.
            tx.execute("UPDATE streams SET body=json_set(body,'$.exposed',json('true'),'$.worktree',?) WHERE scope=? AND actor=?",params![crate::predict::learning::worktree(&project,&s)?,scope,actor])?;
            if age <= 300 {
                let summarize =
                    why && !actor.is_empty() && actor != opaque(&project, &["unassigned", &host])?;
                preview = Some((data, at, summarize));
            }
        } else {
            result["forecast"] = json!({});
            result["reason"] = json!("no recent event at this revision");
        }
    }
    tx.commit()?;
    if let Some((data, at, summarize)) = preview {
        prepared(&mut result, &data, &project, &s, at, why)?;
        if summarize && let Some(view) = compact::extract(&data, &result, at) {
            result["task_memory"] = view;
        }
    }
    result["storage_bytes"] = json!(usage(home, owner)?);
    Ok(result)
}

fn opaque(project: &[u8], values: &[&str]) -> Result<String> {
    use std::fmt::Write;
    let mut hex = String::with_capacity(32);
    for byte in token(project, values)? {
        write!(hex, "{byte:02x}")?;
    }
    Ok(hex)
}

fn prepared(
    result: &mut Value,
    data: &Value,
    project: &[u8],
    s: &Scope,
    at: i64,
    why: bool,
) -> Result<()> {
    use crate::{
        navigation::{read, source},
        store::excluded,
    };
    use blake2::{Blake2b, Digest};
    let mut refs = Vec::new();
    for item in data["refs"].as_array().ok_or("references")? {
        refs.push((
            item[0].as_str().ok_or("key")?,
            item[1].as_str().ok_or("digest")?,
        ));
    }
    let w = &data["shadow"]["window"];
    let window = why
        && w["at"]
            .as_i64()
            .is_some_and(|t| (at - 300..=at).contains(&t));
    if window {
        let k = w["key"].as_str().ok_or("window")?;
        if !refs.iter().any(|(key, _)| *key == k) {
            refs.push((k, w["digest"].as_str().ok_or("digest")?));
        }
    }
    if refs.is_empty() {
        return Ok(());
    }
    let dir = std::fs::File::open(&s.root)?;
    let index = git(&s.root, &["ls-files", "--stage", "-z"])?;
    let mut ranked = vec![None; refs.len()];
    let mut remaining = refs.len();
    for row in index.split_terminator('\0') {
        let (meta, path) = row.split_once('\t').ok_or("index")?;
        if !(meta.starts_with("100644 ") || meta.starts_with("100755 "))
            || !meta.ends_with(" 0")
            || path.is_empty()
            || path.len() > 160
            || !source(path)
            || excluded(path)
            || !(path.as_bytes()[0].is_ascii_alphanumeric() || path.starts_with('_'))
            || !path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
        {
            continue;
        }
        let key = opaque(project, &[path])?;
        let Some(rank) = refs.iter().position(|(k, _)| *k == key) else {
            continue;
        };
        remaining = remaining.saturating_sub(1);
        let Ok(text) = read(&dir, path) else { continue };
        let content = format!("{:x}", Blake2b::<U16>::digest(text.as_bytes()));
        if opaque(project, &[meta, &content])? == refs[rank].1 {
            ranked[rank] = Some(path);
            if why {
                let ranged = window && w["key"] == key && w["digest"] == refs[rank].1;
                if ranged {
                    result["prepared_range"] =
                        json!({"path":path,"line":w["line"],"lines":w["lines"]});
                }
                result["origins"][path] =
                    if ranged || rank < data["direct"].as_u64().unwrap_or(3) as usize {
                        json!("rank or companion test")
                    } else {
                        json!("prior edits")
                    };
            }
        }
        if remaining == 0 {
            break;
        }
    }
    result["prepared"] = json!(ranked.into_iter().flatten().take(3).collect::<Vec<_>>());
    Ok(())
}

// Keep linked constraints separate from direct observations. Session keys
// are used only to count independent support and never appear in the report.
fn preferences(db: &rusqlite::Connection, project: &[u8], at: i64) -> Result<Value> {
    use std::collections::{BTreeMap, BTreeSet, HashMap};
    let mut result = json!({"instruction_signals":{},"correction_signals":{},"linked_instruction_signals":{},"linked_correction_signals":{},"request_author":"unknown","inferred_candidates":{},"observed_sequences":{},"authority":"descriptive only"});
    let mut comparisons = crate::predict::preferences::Comparisons::default();
    let mut support: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut previous = HashMap::<String, HashMap<String, (i64, String)>>::new();
    let mut habits: HashMap<String, (usize, usize)> = HashMap::new();
    let mut stmt = db.prepare(
        "SELECT host,seen,action,CASE WHEN NOT exposed THEN scores END FROM episodes
         WHERE project=? AND seen BETWEEN ? AND ? AND host IS NOT NULL AND host!='' ORDER BY rowid",
    )?;
    let mut rows = stmt.query(params![project, at - 7 * 86400, at])?;
    while let Some(row) = rows.next()? {
        // As in blind replay, a withheld operation can interrupt any stream on its host.
        let streams = previous.entry(row.get(0)?).or_default();
        let seen: i64 = row.get(1)?;
        let Some(raw) = row.get_ref(3)?.as_str_or_null()? else {
            streams.clear();
            continue;
        };
        let scores: Value = serde_json::from_str(raw)?;
        let data = &scores["v3"];
        if data["assigned"] != true {
            streams.clear();
            continue;
        }
        let sid = data["sid"].as_str().ok_or("missing scope")?;
        let session = data["session"].as_str().unwrap_or(sid);
        if data.get("comparison").is_some() {
            comparisons.record(data);
        }
        let linked = data["linked"] == true;
        for pair in data["preferences"].as_array().ok_or("preferences")? {
            if !linked && data["origin"] != "request" {
                continue;
            }
            let field = match (linked, pair[0].as_str()) {
                (false, Some("correction")) => "correction_signals",
                (true, Some("correction")) => "linked_correction_signals",
                (false, Some("instruction")) => "instruction_signals",
                (true, Some("instruction")) => "linked_instruction_signals",
                _ => return Err("unknown signal".into()),
            };
            let tag = pair[1].as_str().ok_or("preference tag")?;
            let counter = &mut result[field][tag];
            *counter = json!(counter.as_u64().unwrap_or_default() + 1);
            if !linked {
                let sessions = support.entry(tag.to_owned()).or_default();
                sessions.insert(session.to_owned());
            }
        }
        let action: String = row.get(2)?;
        if let Some((last, prev)) = streams.insert(sid.to_owned(), (seen, action.clone()))
            && (0..=3600).contains(&seen.saturating_sub(last))
            && data["resumed"] != true
            && data["reset"] == false
        {
            let index = habits.len();
            habits
                .entry(format!("{prev} -> {action}"))
                .or_insert((0, index))
                .0 += 1;
        }
    }
    comparisons.report(&mut result);
    for (tag, sessions) in support {
        if sessions.len() >= 3 {
            result["inferred_candidates"][tag] = json!(sessions.len());
        }
    }
    let mut ranked: Vec<_> = habits.into_iter().collect();
    ranked.sort_unstable_by_key(|(_, (count, index))| (std::cmp::Reverse(*count), *index));
    for (key, (count, _)) in ranked.into_iter().take(8) {
        result["observed_sequences"][key] = json!(count);
    }
    Ok(result)
}

#[test]
fn comparison_replay_is_blind_recent_and_project_local() -> Result<()> {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE episodes(project BLOB, seen INTEGER, exposed INTEGER, host TEXT, action TEXT, scores TEXT)")?;
    let now = 8 * 86400;
    for (i, (project, seen, exposed)) in [
        (1, now, false),
        (1, now, true),
        (2, now, false),
        (1, 1, false),
        (1, now + 1, false),
        (1, now, false),
        (1, now, false),
    ]
    .into_iter()
    .enumerate()
    {
        let data = json!({"v3":{"assigned":true,"origin":"request","reset":true,"preferences":[],
            "sid":format!("test-{i}"),"session":format!("test-{i}"),"comparison":"small patches"}});
        db.execute(
            "INSERT INTO episodes VALUES(?,?,?,'codex','start',?)",
            params![&[project as u8][..], seen, exposed, data.to_string()],
        )?;
    }
    let report = preferences(&db, &[1], now)?;
    let pair = &report["request_comparisons"]["small patches"];
    assert_eq!(pair["sessions"], 3);
    assert_eq!(pair["shadow_candidate"], "small patches");
    assert_eq!(pair["predictions"], 0);
    assert_eq!(report["inferred_candidates"], json!({}));
    assert!(!report.to_string().contains("test-"));
    Ok(())
}

#[test]
fn habits_require_uninterrupted_host_observations() -> Result<()> {
    let db = reports::isolated_store()?;
    for (host, action, at, exposed, assigned) in [
        ("codex", "search", 1, false, true),
        ("hermes", "inspect", 1, false, true),
        ("codex", "edit", 2, true, true),
        ("hermes", "edit", 3, false, true),
        ("codex", "check", 3, false, true),
        ("codex", "inspect", 4, false, false),
        ("codex", "edit", 5, false, true),
        ("codex", "search", 4, false, true),
        ("codex", "edit", 4000, false, true),
    ] {
        let data = json!({"v3":{"assigned":assigned,"origin":"tool","reset":false,"preferences":[],"sid":host}});
        db.execute(
            "INSERT INTO episodes VALUES(?,?,'debug',?,'',?,?,?)",
            params![b"p", host, action, at, data.to_string(), exposed],
        )?;
    }
    assert_eq!(
        preferences(&db, b"p", 4000)?["observed_sequences"],
        json!({"inspect -> edit":1})
    );
    Ok(())
}
