//! Bounded, account-wide projection. Never forward raw records or open a writable store.
use super::*;
use crate::{
    predict::learning::{TOOLS, engine::NAMES},
    store,
};
use std::path::Path;

const LIMIT: i64 = 10_000;
const TURNS: i64 = 500;
const TAGS: [&str; 5] = [
    "local_only",
    "read_only",
    "ask_before_changes",
    "verify_late",
    "minimal_dependencies",
];

fn empty() -> V {
    json!({"events":0,"latest":0,"actions":{},"direct":0,"linked":0,"linked_context":0,"boundary_only":0,"signals":{},
           "checks":{},"exposed":0,"graded":0,"changes":0,"change_hits":0,
           "hits":{},"horizons":{},"picks":{},"decisions":{},"turns":0})
}

fn evidence(row: &mut V, data: &V) {
    if data["assigned"] != true {
        return;
    }
    if data["linked"] == true {
        inc(row, "linked"); // Schema 1 includes boundary-only events.
        inc(
            row,
            if data["boundary_only"] == true {
                "boundary_only"
            } else {
                "linked_context"
            },
        );
        return;
    }
    if data["origin"] != "request" || !(data["linked"].is_null() || data["linked"] == false) {
        return;
    }
    inc(row, "direct");
    for pair in list(&data["preferences"]) {
        if let [kind, tag] = list(pair)
            && TAGS.contains(&s(tag))
            && matches!(s(kind), "instruction" | "correction")
        {
            inc(&mut row["signals"][s(tag)], s(kind))
        }
    }
}

// Share the CLI's scorer, but accept only fixed-size, binary trial records. No dynamic
// keys from the store enter the response, even when a future build adds a model.
fn score(row: &mut V, host: &str, scores: &V) {
    let mut input = json!({});
    if let [votes, hit, change, switch, heads] = list(&scores["ensemble_v1"])
        && list(votes).len() == NAMES.len()
        && list(heads).len() == 2
        && list(votes)
            .iter()
            .chain(list(heads))
            .chain([hit, change, switch])
            .all(V::is_boolean)
    {
        input["ensemble_v1"] = scores["ensemble_v1"].clone();
    }
    for (name, _, seconds) in WINDOWS {
        if name == "immediate" {
            continue;
        }
        let samples = list(&scores[name]);
        let valid = |sample: &V| match list(sample) {
            [a, b, t] => {
                matches!(a.as_i64(), Some(0 | 1))
                    && matches!(b.as_i64(), Some(0 | 1))
                    && t.as_i64().is_some_and(|n| (0..=seconds).contains(&n))
            }
            _ => false,
        };
        if (1..=64).contains(&samples.len()) && samples.iter().all(valid) {
            input[name] = scores[name].clone();
        }
    }
    if input.as_object().is_none_or(|x| x.is_empty()) {
        return;
    }
    let mut stats = json!({});
    observed(&mut stats, host, "", false, &input);
    let trial = &stats["adaptive"][host];
    if !trial.is_null() {
        comparisons(&mut row["routing"], scores);
        inc(row, "graded");
        for name in ["changes", "change_hits"] {
            add(row, name, n(&trial[name]))
        }
        for key in NAMES.into_iter().chain(["selected"]) {
            add(&mut row["hits"], key, n(&trial[key]))
        }
    }
    for (name, _, _) in WINDOWS {
        let r = &stats["scores"][name];
        if !r.is_null() {
            let pair = &mut row["horizons"][name];
            *pair = json!([
                n(&pair[0]) + n(&r["hits"]),
                n(&pair[1]) + n(&r["evaluated"])
            ]);
        }
    }
}

fn predict(db: &Connection, out: &mut V, at: i64) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    let paused = tx.query_row("SELECT paused FROM meta", [], |r| r.get::<_, bool>(0))?;
    let auto = crate::predict::learning::assist::enabled(&tx)?;
    out["mode"] = json!(if paused {
        "paused"
    } else if auto {
        "automatic"
    } else {
        "shadow"
    });
    {
        let mut query = tx.prepare(
            "SELECT host,action,seen,exposed,outcome,
            CASE WHEN length(CAST(scores AS BLOB))<=32768 THEN scores END
            FROM episodes WHERE seen BETWEEN ? AND ? ORDER BY seen DESC,rowid DESC LIMIT ?",
        )?;
        let mut rows = query.query(params![at - 7 * DAY, at, LIMIT + 1])?;
        let mut count = 0;
        while let Some(event) = rows.next()? {
            if count == LIMIT {
                out["limited"] = json!(true);
                break;
            }
            count += 1;
            let host = event.get_ref(0)?.as_str().unwrap_or_default();
            if !HOSTS.contains(&host) {
                inc(out, "skipped");
                continue;
            }
            let row = &mut out["agents"][host];
            inc(row, "events");
            let seen = event.get::<_, i64>(2)?;
            if row["latest"] == 0 {
                row["latest"] = json!(seen)
            }
            let action = event.get_ref(1)?.as_str().unwrap_or_default();
            if TOOLS.contains(&action) {
                inc(&mut row["actions"], action)
            }
            if action == "check" {
                let outcome = match event.get_ref(4)?.as_str().unwrap_or_default() {
                    "passed" => "passed",
                    "failed" => "failed",
                    _ => "inconclusive",
                };
                let check = &mut row["checks"][outcome];
                inc(check, "count");
                if check["latest"].is_null() {
                    check["latest"] = json!(seen)
                }
            }
            let exposed = event.get::<_, bool>(3)?;
            if exposed {
                inc(row, "exposed");
            }
            let Ok(scores) =
                serde_json::from_str::<V>(event.get_ref(5)?.as_str().unwrap_or_default())
            else {
                inc(out, "skipped");
                continue;
            };
            let data = &scores["v3"];
            if data["assigned"] == true && data["origin"] == "request" && data["linked"] != true {
                let route = match s(&data["route"]) {
                    "named" => "named",
                    "thread" => "thread",
                    "UserPromptSubmit" | "SessionStart" | "PreInvocation" => "workspace",
                    _ => "other",
                };
                inc(&mut row["request_routes"], route);
                if exposed {
                    inc(row, "exposed_requests");
                }
            }
            if exposed {
                continue;
            }
            evidence(row, data);
            score(row, host, &scores);
        }
    }
    if auto && !paused && exists(&tx, "streams")? {
        let mut q=tx.prepare("SELECT seen, CASE WHEN length(CAST(body AS BLOB))<=65536 THEN body END
            FROM streams WHERE host=? AND seen BETWEEN ? AND ? ORDER BY seen DESC,rowid DESC LIMIT 1")?;
        for h in HOSTS {
            let mut cursor = q.query(params![h, at - 3600, at])?;
            let Some(stream) = cursor.next()? else {
                continue;
            };
            let seen = stream.get::<_, i64>(0)?;
            let row = &mut out["agents"][h];
            let Ok(state) =
                serde_json::from_str::<V>(stream.get_ref(1)?.as_str().unwrap_or_default())
            else {
                continue;
            };
            if seen < n(&row["latest"]) || state["closed"] != false || state["exposed"] != true {
                continue;
            }
            for (key, _, ttl) in WINDOWS {
                let action = s(&state["picks"][key]);
                if key != "immediate" && at - seen <= ttl && TOOLS.contains(&action) {
                    row["picks"][key] = json!(action)
                }
            }
        }
    }
    Ok(())
}

fn category(file: &str) -> &'static str {
    let name = file.rsplit('/').next().unwrap_or_default();
    if file.starts_with(".github/workflows/")
        || matches!(name, "Dockerfile" | "render.yaml" | ".gitlab-ci.yml")
    {
        "delivery"
    } else if file
        .split('/')
        .any(|part| matches!(part, "migrations" | "migration"))
        || matches!(name, "schema.sql" | "schema.prisma")
    {
        "schema"
    } else if matches!(
        name,
        "package.json"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "Cargo.toml"
            | "Cargo.lock"
            | "go.mod"
            | "go.sum"
            | "pyproject.toml"
            | "uv.lock"
            | "requirements.txt"
            | "poetry.lock"
    ) {
        "dependencies"
    } else if file
        .split('/')
        .any(|part| matches!(part, "test" | "tests" | "__tests__"))
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.starts_with("test_")
        || name.ends_with("_test.go")
    {
        "tests"
    } else if name.ends_with(".md") || file.starts_with("docs/") {
        "docs"
    } else {
        "other"
    }
}

// Checkpoints describe the worktree, not authorship or intent. Group repeated
// observations instead of manufacturing a decision for every changed file.
fn checkpoints(db: &Connection, out: &mut V, at: i64) -> Result<()> {
    let mut query = db.prepare(
        "SELECT harness,turn_num,unixepoch(created_at),
        CASE WHEN length(CAST(changed_files AS BLOB))<=65536 THEN changed_files END
        FROM turn_checkpoints WHERE unixepoch(created_at) BETWEEN ? AND ? AND changed_files!=''
        ORDER BY created_at DESC,rowid DESC LIMIT ?",
    )?;
    let mut rows = query.query(params![at - 7 * DAY, at, TURNS + 1])?;
    let mut count = 0;
    while let Some(entry) = rows.next()? {
        if count == TURNS {
            out["history_limited"] = json!(true);
            break;
        }
        count += 1;
        let host = entry.get_ref(0)?.as_str().unwrap_or_default();
        if !HOSTS.contains(&host) {
            continue;
        }
        let Ok(files) = entry.get_ref(3)?.as_str() else {
            inc(out, "skipped");
            continue;
        };
        let row = &mut out["agents"][host];
        inc(row, "turns");
        let groups = files
            .split(", ")
            .map(category)
            .collect::<std::collections::BTreeSet<_>>();
        for kind in &groups {
            let item = &mut row["decisions"][*kind];
            inc(item, "count");
            if item["latest"].is_null() {
                item["latest"] = json!(entry.get::<_, i64>(2)?);
                item["turn"] = json!(entry.get::<_, i64>(1)?);
                item["alongside"] = json!(groups.iter().filter(|k| *k != kind).collect::<Vec<_>>());
            }
        }
    }
    Ok(())
}

pub(crate) fn report(home: &Path) -> Result<V> {
    let at = store::now()? as i64;
    let mut out = json!({"schema":1,"state":"empty","at":at,"mode":"unknown","agents":{},
        "limited":false,"history_limited":false,"skipped":0,"history":"missing"});
    for h in HOSTS {
        out["agents"][h] = empty()
    }
    if let Some(db) = store::read_only(home, "predict")? {
        predict(&db, &mut out, at)?;
        out["state"] = json!("ok");
    }
    if let Some(db) = store::read_only(home, "history")? {
        checkpoints(&db, &mut out, at)?;
        out["history"] = json!("ok");
        out["state"] = json!("ok");
    }
    Ok(out)
}
