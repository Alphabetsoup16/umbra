//! Project-local reports. Scoring, replay and policy search never issue forecasts to clients.
use crate::Result;
use rusqlite::{Connection, params};
use serde_json::{Value as V, json};
use std::collections::{HashMap as Map, HashSet as Set};

mod challenger;
pub(crate) mod dashboard;
mod decisions;
pub(crate) use decisions::REQUESTS;
mod recovery;
mod research;
mod timelines;

const DAY: i64 = 86400;
const HOSTS: [&str; 4] = ["antigravity", "claude", "codex", "hermes"];
const MIN_EVENTS: usize = 1000;
const MIN_CASES: usize = 200;
const MIN_SESSIONS: usize = 20;
use crate::predict::learning::{NEXT, WINDOWS};

fn s(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn n(v: &V) -> i64 {
    v.as_i64().unwrap_or_else(|| i64::from(v == true))
}
fn f(v: &V) -> f64 {
    v.as_f64().unwrap_or_else(|| n(v) as f64)
}
fn list(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn add(v: &mut V, key: &str, x: i64) {
    v[key] = json!(n(&v[key]) + x)
}
fn inc(v: &mut V, key: &str) {
    add(v, key, 1)
}
fn profile(v: &V) -> bool {
    matches!(s(v), "go" | "node" | "python")
}
fn session(v: &V) -> &str {
    s(v.get("session").unwrap_or(&v["sid"]))
}
fn rounded(x: f64, digits: usize) -> f64 {
    // Decimal rounding preserves ties for exact fractions and binary representations.
    format!("{x:.digits$}").parse().unwrap_or(x)
}
fn rate(num: usize, den: usize) -> Option<f64> {
    (den > 0).then(|| rounded(num as f64 / den as f64, 4))
}
fn median(mut a: Vec<i64>) -> V {
    if a.is_empty() {
        return V::Null;
    }
    a.sort_unstable();
    let i = a.len() / 2;
    if a.len() % 2 == 1 {
        json!(a[i])
    } else {
        json!((a[i - 1] + a[i]) as f64 / 2.)
    }
}
fn exists(db: &Connection, name: &str) -> Result<bool> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name=?)",
        [name],
        |r| r.get(0),
    )?)
}

fn stats(db: &Connection, project: &[u8], at: i64) -> Result<V> {
    let mut result = json!({"delivery_basis":"committed_only","unavailable_attempts":null,"delivery":{},"hosts":{},"actions":{},"exposed":0,"issued":{},"scores":{}});
    result["patterns"] = json!(db.query_row(
        "SELECT count(*) FROM patterns WHERE project=? AND seen BETWEEN ? AND ?",
        params![project, at - 90 * DAY, at],
        |r| r.get::<_, i64>(0)
    )?);
    if exists(db, "delivery")? {
        let mut q=db.prepare("SELECT host,sum(accepted),sum(rejected),min(hour) FROM delivery WHERE project=? AND hour BETWEEN ? AND ? GROUP BY host")?;
        let mut rows = q.query(params![project, at / 3600 - 167, at / 3600])?;
        while let Some(r) = rows.next()? {
            let (host, ok, no) = (
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
            );
            if let Some((metric, tail)) = host.split_once(':')
                && let Some((arm, client)) = tail.split_once(':')
                && super::learning::USAGE_ARMS.contains(&arm)
                && matches!(client, "codex" | "antigravity")
            {
                let row = &mut result["turn_usage"][client][arm];
                match metric {
                    "turn" => {
                        row["closed"] = json!(ok);
                        row["first_retained_hour"] = json!(r.get::<_, i64>(3)?);
                        row["measured"] = json!(no);
                        row["missing_receipts"] = json!(ok - no);
                    }
                    "cost" => {
                        row["tokens"] = json!(ok);
                        row["cached"] = json!(no);
                        row["uncached"] = json!(ok - no);
                    }
                    "read_cold" | "read_hold" | "read_prepare" => {
                        row["shadow"][&metric[5..]] = json!({"above_cost":ok,"below_cost":no});
                    }
                    "overlap" => {
                        row["matched_turns"] = json!(ok);
                        row["observable_turns"] = json!(no);
                    }
                    "reads" | "searches" | "revisit" | "revisit_cost" | "prior_read" => {
                        let (a, b) = match metric {
                            "prior_read" => ("reuse_hits", "reuse_forecasts"),
                            "reads" => ("repeat_reads", "sized_reads"),
                            "searches" => ("consecutive_searches", "successful_searches"),
                            "revisit" => ("repeat_turns", "repeat_bytes"),
                            _ => ("measured_repeat_turns", "repeat_turn_uncached"),
                        };
                        row["work_shadow"][a] = json!(ok);
                        row["work_shadow"][b] = json!(no);
                    }
                    "caller_read" | "other_read" => {
                        row["caller_shadow"][metric] = json!(ok);
                        row["caller_shadow"]["observable_turns"] = json!(no);
                    }
                    "neural" => {
                        row["neural_shadow"] = json!({"matched_turns":ok,"observable_turns":no})
                    }
                    "files" => {
                        row["matched_files"] = json!(ok);
                        row["proposed_files"] = json!(no);
                    }
                    "trial" => {
                        row["trial_candidates"] = json!(ok);
                        row["trial_observed"] = json!(no);
                    }
                    "confirmed" => {
                        row["confirmed_bytes"] = json!(ok);
                        row["unknown_volume_turns"] = json!(no);
                    }
                    "volume" => {
                        row["matched_file_bytes"] = json!(ok);
                        row["packet_bytes"] = json!(no);
                    }
                    "tools" => {
                        row["observed_tools"] = json!(ok);
                        row["inspections"] = json!(no);
                    }
                    _ => {}
                }
                continue;
            }
            if let Some((kind, client @ ("codex" | "antigravity"))) = host.split_once(':') {
                match kind {
                    "runner" => {
                        result["check_coverage"][client]["runner_recorded"] = json!(ok);
                        result["check_coverage"][client]["runner_unassigned"] = json!(no);
                        continue;
                    }
                    "shell_zero" | "shell_nonzero" | "shell_unknown" => {
                        result["check_coverage"][client][kind] = json!(ok);
                        continue;
                    }
                    _ => {}
                }
            }
            if host == "reservation:denied" {
                result["denied_reservations"] = json!(ok);
                continue;
            }
            if let Some(agent) = host.strip_prefix("reuse:") {
                result["shared_reuse"][agent] = json!({"passed":ok,"failed":no,"joined":ok+no});
                continue;
            }
            result["delivery"][host] = json!({"received":ok+no,"accepted":ok,"rejected":no});
        }
    }
    Ok(result)
}
// Both dashboard and project reports use the same paired denominator.
// Older rows can compare experts, but never invent a missing shadow vote.
fn comparisons(row: &mut V, scores: &V) {
    let [votes, correct, changed, switched, _] = list(&scores["ensemble_v1"]) else {
        return;
    };
    use crate::predict::learning::engine::NAMES;
    if list(votes).len() != NAMES.len()
        || !list(votes)
            .iter()
            .chain([correct, changed, switched])
            .all(V::is_boolean)
    {
        return;
    }
    let pair = |row: &mut V, name: &str, hit: &V, change: &V| {
        let m = &mut row[name];
        inc(m, "graded");
        add(m, "hits", n(hit));
        add(m, "wins", n(hit) * (1 - n(correct)));
        add(m, "losses", n(correct) * (1 - n(hit)));
        add(m, "changes", n(changed));
        add(m, "exact_changes", n(changed) * n(hit));
        add(m, "detected", n(changed) * n(change));
        add(m, "false_alarms", (1 - n(changed)) * n(change));
    };
    pair(row, "selected", correct, switched);
    for (name, hit) in NAMES.iter().zip(list(votes)) {
        if hit != correct {
            inc(
                &mut row["experts"][*name],
                if hit == true { "wins" } else { "losses" },
            );
        }
    }
    let routing = list(&scores["routing_v1"]);
    if routing.len() == 2
        && routing
            .iter()
            .all(|p| list(p).len() == 2 && list(p).iter().all(V::is_boolean))
    {
        for (name, p) in ["vote", "run"].into_iter().zip(routing) {
            pair(row, name, &p[0], &p[1]);
        }
    }
}
fn observed(result: &mut V, host: &str, action: &str, exposed: bool, scores: &V) {
    inc(&mut result["hosts"], host);
    inc(&mut result["actions"], action);
    if exposed {
        inc(result, "exposed");
        return;
    }
    if let reason @ ("late" | "abstained" | "expired") = s(&scores["training"]) {
        inc(&mut result["training"][host], reason)
    }
    if let [hits, correct, changed, switched, heads] = list(&scores["ensemble_v1"]) {
        inc(&mut result["training"][host], "scored");
        let tally = &mut result["adaptive"][host];
        inc(tally, "evaluated");
        for (name, hit) in crate::predict::learning::engine::NAMES
            .iter()
            .zip(list(hits))
        {
            add(tally, name, n(hit));
        }
        add(tally, "selected", n(correct));
        add(tally, "changes", n(changed));
        add(tally, "change_hits", n(changed) * n(correct));
        for (name, flag) in [
            ("selected", switched),
            ("linear", &heads[0]),
            ("neural", &heads[1]),
        ] {
            let row = &mut tally["switches"][name];
            add(row, "detected", n(changed) * n(flag));
            add(row, "false_alarms", (1 - n(changed)) * n(flag));
        }
    }
    if let [hit, baseline] = list(&scores["different_file"]) {
        let tally = &mut result["different_file"][host];
        inc(tally, "evaluated");
        add(tally, "hits", n(hit));
        add(tally, "recency_hits", n(baseline));
    }
    if let [source, results] = list(&scores["selection"]) {
        let tally = &mut result["selection"][host];
        inc(tally, "evaluated");
        for (i, name) in ["model", "repeat", "common"].into_iter().enumerate() {
            if results[i] == true {
                inc(tally, name);
                if source == name {
                    inc(tally, "selected");
                }
            }
        }
    }
    if let [hit, prior] = list(&scores["stage"]) {
        let stage = &mut result["stage_changes"][host];
        inc(stage, "evaluated");
        if hit == true {
            inc(stage, "hits");
        }
        if prior == true {
            inc(stage, "prior_hits");
        }
    }
    for name in list(&scores["issued"]) {
        inc(&mut result["issued"], s(name))
    }
    for (name, rows) in scores.as_object().into_iter().flatten() {
        if name != "file" && !WINDOWS.iter().any(|w| w.0 == name) {
            continue;
        }
        let summary = &mut result["scores"][name];
        if summary.is_null() {
            *summary = json!({});
        }
        for row in list(rows) {
            inc(summary, "evaluated");
            add(summary, "hits", n(&row[0]));
            if matches!(name.as_str(), "next" | "immediate") {
                add(summary, "repeat_hits", n(&row[1]))
            }
            if n(&row[0]) != 0 {
                add(summary, "lead_seconds_total", n(&row[2]))
            }
        }
    }
}

// Limit decoding independently of history size. This reports delivery, including
// exposed events, not the blind sample used to measure forecast quality.
pub(super) fn recent(db: &Connection, project: &[u8], at: i64) -> Result<V> {
    // Bound before sorting by insertion order. IDs stay in this scan only.
    let mut q = db.prepare(
        "SELECT host,seen,json_extract(scores,'$.v3.origin','$.v3.session','$.v3.sid',
         '$.v3.assigned','$.v3.reset','$.v3.resumed','$.v3.linked','$.v3.boundary_only')
         FROM (SELECT rowid AS id,host,seen,scores FROM episodes
         WHERE project=? AND seen BETWEEN ? AND ? ORDER BY seen DESC,rowid DESC LIMIT 128)
         ORDER BY id",
    )?;
    let mut rows = q.query(params![project, at - 7 * DAY, at])?;
    let mut recent = json!({});
    let mut pending = Map::new();
    let mut count = 0;
    while let Some(row) = rows.next()? {
        count += 1;
        let host: String = row.get(0)?;
        if !HOSTS.contains(&host.as_str()) {
            continue;
        }
        let seen: i64 = row.get(1)?;
        let [
            origin,
            session,
            scope,
            assigned,
            reset,
            resumed,
            linked,
            boundary,
        ]: [V; 8] = serde_json::from_str(row.get_ref(2)?.as_str()?)?;
        let key = (host.clone(), s(&session).to_owned());
        let prior = pending.remove(&key);
        let known = assigned == true && !key.1.is_empty() && !s(&scope).is_empty();
        match s(&origin) {
            "request" => {
                recent[&host]["request"] = json!(true);
                inc(&mut recent[&host], "requests");
                if known {
                    pending.insert(key, (scope, seen));
                }
            }
            "tool" => {
                let row = &mut recent[&host];
                row["tool"] = json!(true);
                inc(row, "tools");
                if linked == true {
                    inc(
                        row,
                        if boundary == true {
                            "boundaries"
                        } else {
                            "linked"
                        },
                    );
                } else if known
                    && boundary != true
                    && reset == false
                    && resumed != true
                    && let Some((revision, start)) = prior
                    && revision == scope
                    && (0..=3600).contains(&seen.saturating_sub(start))
                {
                    inc(row, "matched_requests");
                }
            }
            _ => {}
        }
    }
    if count == 128 {
        for signals in recent.as_object_mut().unwrap().values_mut() {
            signals["sample_full"] = json!(true);
        }
    }
    Ok(recent)
}

fn coverage(c: &mut V) {
    let eligible = n(&c["eligible"]);
    c["excluded"] = json!(n(&c["retained"]) - eligible);
    c["coverage"] = json!(if eligible == 0 {
        "excluded_only"
    } else if n(&c["runner"]) == eligible {
        "runner_only"
    } else if n(&c["request"]) == 0 {
        if n(&c["linked"]) > 0 {
            "linked_only"
        } else if n(&c["boundary_only"]) > 0 {
            "boundary_only"
        } else {
            "no_request"
        }
    } else if n(&c["runner"]) + n(&c["tool"]) == 0 {
        "no_operation"
    } else {
        "observed"
    });
}

struct Episode {
    id: i64,
    host: String,
    action: String,
    seen: i64,
    outcome: Option<String>,
    goal: Option<String>,
    exposed: bool,
    raw: String,
}

fn snapshot(db: &Connection, project: &[u8], at: i64, view: &str) -> Result<(V, Vec<Episode>)> {
    let tx = db.unchecked_transaction()?;
    let mut out = if matches!(view, "--stats" | "--summary") {
        stats(&tx, project, at)?
    } else {
        json!({})
    };
    out["pending_intents"]=json!(tx.query_row("SELECT count(*) FROM streams WHERE project=? AND seen BETWEEN ? AND ? AND json_extract(body,'$.exposed')=0 AND json_extract(body,'$.follow.at') BETWEEN ? AND ?",params![project,at-3600,at,at-1800,at],|r|r.get::<_,i64>(0))?);
    // Copy the bounded projection in one consistent snapshot. Relinquish the
    // rollback-journal read lock before sorting, parsing JSON or scoring.
    let records = {
        let mut q = tx.prepare(
            "SELECT rowid,host,action,seen,outcome,goal,exposed,scores FROM episodes
            WHERE project=? AND seen BETWEEN ? AND ?",
        )?;
        q.query_map(params![project, at - 7 * DAY, at], |r| {
            Ok(Episode {
                id: r.get(0)?,
                host: r.get::<_, Option<String>>(1)?.unwrap_or_default(),
                action: r.get(2)?,
                seen: r.get(3)?,
                outcome: r.get(4)?,
                goal: r.get(5)?,
                exposed: r.get(6)?,
                raw: r.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    tx.commit()?;
    Ok((out, records))
}

fn collect(db: &Connection, project: &[u8], at: i64, view: &str) -> Result<(V, Vec<V>)> {
    let (mut out, mut records) = snapshot(db, project, at, view)?;
    let mut rows_by_time = Vec::new();
    let mut gaps = Map::<String, usize>::new();
    let mut previous = Map::new();
    let mut collection = json!({});
    // One pending offer per client/session. A revision change invalidates the
    // comparison. Never pass an exposed row to the blind prediction engine.
    let mut offers = Map::<(String, String), (String, i64, bool)>::new();
    let (mut retained, mut eligible, mut transitions) = (0, 0, 0);
    records.sort_unstable_by_key(|r| r.id);
    for Episode {
        host,
        action,
        seen,
        outcome,
        goal,
        exposed,
        raw,
        ..
    } in records
    {
        let mut scores: V = serde_json::from_str(&raw)?;
        if view == "--stats" {
            observed(&mut out, &host, &action, exposed, &scores);
            if !exposed && scores["ensemble_v1"].is_array() {
                comparisons(&mut out["routing"][&host], &scores);
            }
        }
        let mut e = scores.get_mut("v3").map(V::take).unwrap_or_default();
        let c = &mut collection[if host.is_empty() { "unknown" } else { &host }];
        retained += 1;
        inc(c, "retained");
        let reason = if !e.is_object() || e == json!({}) || host.is_empty() {
            "legacy"
        } else if exposed {
            "exposed"
        } else if n(&e["assigned"]) == 0 {
            "unassigned"
        } else {
            "eligible"
        };
        inc(c, reason);
        if reason == "eligible" && e["origin"] == "request" {
            if let (Some(total @ 2..=4), Some(direct)) = (
                e["caller_counts"][0].as_i64(),
                e["caller_counts"][1].as_i64(),
            ) && (0..=total).contains(&direct)
            {
                let counts = &mut c["caller_shadow"];
                inc(counts, "comparisons");
                add(counts, "text_files", total);
                add(counts, "direct_files", direct);
            }
            if let Some(k @ 1..=2) = e["nn_count"].as_i64() {
                inc(&mut c["neural_shadow"], "offers");
                add(&mut c["neural_shadow"], "files", k);
            }
            let metric = &e["projection"];
            if let (Some(full @ 1..=32768), Some(bytes @ 1..=1536), Some(outline @ 0..=2)) =
                (metric[0].as_i64(), metric[1].as_i64(), metric[2].as_i64())
                && bytes <= full
            {
                let counts = &mut c["adaptive_shadow"];
                inc(counts, ["bodies", "outline", "graded"][outline as usize]);
                if metric[3] == true {
                    inc(counts, "test_leads");
                }
                add(counts, "body_bytes", full);
                add(counts, "selected_bytes", bytes);
            }
            if e["context_v2"] == 16 {
                inc(&mut c["adaptive_shadow"], "reuse_candidates");
            }
        }
        // Capture the intake funnel before censoring exposed turns. Exposure
        // must still break all blind comparisons, including tool follow-ups.
        if exposed && e["assigned"] == true && e["origin"] == "request" {
            inc(c, "exposed_requests");
        }
        if !offers.is_empty() || e["context_sent"] == true {
            let sid = s(&e["sid"]);
            let session = session(&e);
            if session.is_empty() || sid.is_empty() || e["assigned"] != true {
                offers.retain(|(client, _), _| client != &host);
            } else {
                let key = (host.clone(), session.to_owned());
                let prior = offers.remove(&key);
                if exposed && e["origin"] == "request" && e["context_sent"] == true {
                    inc(&mut c["source_context"], "offered");
                    inc(&mut c["source_context"], "unobserved");
                    if let Some(bytes @ 1..=65536) = e["context_bytes"].as_i64() {
                        inc(&mut c["source_context"], "measured_packets");
                        add(&mut c["source_context"], "bytes", bytes);
                    }
                    offers.insert(key, (sid.to_owned(), seen, false));
                } else if exposed
                    && e["linked"] != true
                    && e["reset"] != true
                    && matches!(s(&e["origin"]), "tool" | "runner")
                    && matches!(action.as_str(), "inspect" | "search" | "edit" | "check")
                    && let Some((scope, start, observed)) = prior
                    && scope == sid
                    && (0..=300).contains(&seen.saturating_sub(start))
                {
                    if !observed {
                        add(&mut c["source_context"], "unobserved", -1);
                        inc(&mut c["source_context"]["first_operation"], &action);
                    }
                    if e["origin"] == "tool" {
                        inc(&mut c["source_context"]["observed_tools"], &action);
                    }
                    offers.insert(key, (scope, start, true));
                }
            }
        }
        if reason != "eligible" {
            *gaps.entry(host).or_default() += 1;
            continue;
        }
        // A withheld row may belong to any stream on this host. Reset
        // each affected stream once, in memory only, before any consumer
        // can score across the gap or train cold replay on a false pair.
        let gap = gaps.get(&host).copied().unwrap_or_default();
        if e["origin"] == "tool" {
            let key = match s(&e["reply"]) {
                _ if e["tool_ok"] == true => "success",
                code @ ("missing" | "empty" | "text" | "other") => code,
                _ => "unmeasured",
            };
            inc(&mut c["tool_replies"], key);
            if key == "unmeasured" && e["limited"] == true {
                inc(c, "outcome_withheld");
            }
            if e["after_tool_error"] == true {
                inc(c, "after_tool_error");
            }
        }
        // Derive coverage during the existing scan. Storing a flag on
        // every tool observation can tip SQLite rows onto extra pages.
        let prior = previous
            .entry((host.clone(), s(&e["sid"]).to_owned()))
            .or_insert((gap, seen, false));
        if prior.0 != gap || seen < prior.1 {
            e["blind_break"] = json!(true);
            e["reset"] = json!(true);
        }
        let started = e["origin"] == "request"
            || e["linked"] == true
            || (prior.2
                && e["reset"] != true
                && e["resumed"] != true
                && seen.saturating_sub(prior.1) <= 3600);
        *prior = (gap, seen, started);
        for (key, yes) in [
            ("paired", e["decision"]["key"][0] == "interaction"),
            ("turn_starts", e["turn_start"] == true),
            (
                "complete_links",
                e["linked"] == true && e["boundary_only"] != true && e["complete_link"] == true,
            ),
            ("task_resets", e["boundary"] == "task"),
            ("linked", e["linked"] == true && e["boundary_only"] != true),
            (
                "boundary_only",
                e["linked"] == true && e["boundary_only"] == true,
            ),
            (
                "hint_channel",
                e["origin"] == "request" && e["channel"] == true,
            ),
            (
                "observation_only",
                e["origin"] == "request" && e["channel"] == false,
            ),
            ("unpaired_operations", e["origin"] == "tool" && !started),
            ("edit_echoes", e["route"] == "edit_echo"),
            (
                "named_requests",
                e["origin"] == "request" && e["route"] == "named",
            ),
        ] {
            if yes {
                inc(c, key)
            }
        }
        inc(
            c,
            match s(&e["origin"]) {
                x @ ("request" | "runner" | "tool" | "lifecycle") => x,
                _ => "unknown",
            },
        );
        eligible += 1;
        transitions += n(&e["transition"]);
        e["host"] = json!(host);
        e["action"] = json!(action);
        e["at"] = json!(seen);
        e["outcome"] = json!(outcome);
        e["goal"] = json!(goal);
        rows_by_time.push(e);
    }
    for c in collection.as_object_mut().ok_or("collection")?.values_mut() {
        coverage(c)
    }
    let missing = HOSTS
        .into_iter()
        .filter(|&h| collection.get(h).is_none())
        .collect::<Vec<_>>();
    let mut details = json!({"eligible_events":eligible,"excluded_events":retained-eligible,"transitions":transitions,"policy":"0.9","collection":collection,"retained_events":retained,"window_days":7,"automatic_promotion":false,"by_host":{},"unobserved_hosts":missing});
    out.as_object_mut()
        .ok_or("report")?
        .append(details.as_object_mut().ok_or("details")?);
    if view == "--readiness" {
        out["minimum_events"] = json!(MIN_EVENTS);
        out["minimum_scored"] = json!(MIN_CASES);
        out["minimum_sessions"] = json!(MIN_SESSIONS);
        out["human_interventions"] = json!("unmeasured");
        out["agent_usefulness"] = json!("unmeasured");
    }
    Ok((out, rows_by_time))
}

/// Timelines preserve ingestion order even when wall time changes. A reset starts
/// a fresh timeline without erasing earlier opportunities for the same actor.
struct Series<'a> {
    events: Vec<&'a V>,
    lines: Vec<Vec<usize>>,
    loc: Vec<(usize, usize)>,
}
impl<'a> Series<'a> {
    fn new(events: Vec<&'a V>) -> Self {
        Self::filtered(events, |_| true)
    }

    fn filtered(mut events: Vec<&'a V>, include: impl Fn(&V) -> bool) -> Self {
        let mut lines: Vec<Vec<usize>> = vec![];
        let mut loc = Vec::with_capacity(events.len());
        let mut active = Map::new();
        events.retain(|&e| {
            let sid = s(&e["sid"]);
            if !include(e) {
                // A feature missing on an intermediate row breaks only
                // this stream's feature-specific window.
                active.remove(sid);
                return false;
            }
            let i = loc.len();
            if e["reset"] == true || !active.contains_key(sid) {
                active.insert(sid, lines.len());
                lines.push(vec![])
            }
            let line = active[sid];
            loc.push((line, lines[line].len()));
            lines[line].push(i);
            true
        });
        Self { events, lines, loc }
    }
    fn next(&self, i: usize, k: usize) -> impl DoubleEndedIterator<Item = &'a V> + '_ {
        let (line, p) = self.loc[i];
        self.lines[line][p + 1..]
            .iter()
            .take(k)
            .map(|&j| self.events[j])
    }
    fn prior(&self, i: usize, k: usize) -> impl DoubleEndedIterator<Item = &'a V> + '_ {
        let (line, p) = self.loc[i];
        self.lines[line][p.saturating_sub(k)..p]
            .iter()
            .map(|&j| self.events[j])
    }
}

pub(crate) fn isolated_store() -> Result<Connection> {
    let db = Connection::open_in_memory()?;
    let schema: V = serde_json::from_str(include_str!("../../resources/schema.json"))?;
    for stmt in list(&schema["predict"]) {
        db.execute_batch(s(stmt))?;
    }
    Ok(db)
}

pub fn report(db: &Connection, project: &[u8], at: i64, view: &str) -> Result<V> {
    if view == "--research" {
        return research::run(db, project, at);
    }
    let (mut out, mut events) = collect(db, project, at, view)?;
    if view == "--summary" {
        return Ok(summary(&out, &events));
    }
    let replay = view == "--replay";
    if replay || view == "--stats" {
        out["sequence_replay"] = crate::predict::learning::engine::sequence::evaluate(&events);
    }
    // Preserve ingestion order across hosts for discounted project-level evidence.
    if replay {
        let cold = isolated_store()?;
        for event in &mut events {
            let mut result = crate::predict::learning::replay(&cold, event)?;
            event["candidate"] = result["candidate"].take();
            event["cold"] = result["cold"].take();
        }
    }
    let mut groups: Map<&str, Vec<&V>> = Map::new();
    for event in &events {
        groups.entry(s(&event["host"])).or_default().push(event);
    }
    for (host, events) in groups {
        let seq = Series::new(events);
        let mut summary = json!({"events":seq.events.len(),"decisions":decisions::report(&seq,replay),"shadow_value":timelines::shadow(&seq),"next_intent":timelines::intent(&seq.events)});
        if replay {
            summary["workflow_shadow"] = workflow(&seq.events);
            summary["challengers"] = challenger::run(&seq);
            summary["challengers"]["intelligence"]["collection"]["context_v2"]["delivered"] =
                json!(n(&out["collection"][host]["source_context"]["offered"]));
            summary["recovery"] = recovery::summary(&seq)
        }
        for (name, steps, seconds, target) in WINDOWS
            .into_iter()
            .map(|(name, steps, seconds)| (name, steps, seconds, 0.75))
            .chain([("file", 8, 300, 0.65), ("profile", 8, 300, 0.85)])
        {
            summary["capabilities"][name] =
                timelines::score(&seq, name, steps, seconds, target, "forecast");
            if replay {
                summary["cold_replay"][name] =
                    timelines::score(&seq, name, steps, seconds, target, "candidate")
            }
        }
        let current = Series::filtered(seq.events, |e| e.get("branches").is_some());
        summary["trajectory_events"] = json!(current.events.len());
        summary["outcomes"] = timelines::outcomes(&current);
        summary["trajectories"] = timelines::paths(&current, replay);
        out["by_host"][host] = summary;
    }
    Ok(out)
}

// Separate from the live forecast and its hint qualification. Only direct
// requests start trials. Withheld rows, restarts and linked context break them.
fn workflow(events: &[&V]) -> V {
    use super::followup::{Stream, Study};
    let mut study = Study::default();
    let mut streams = Map::<&str, (&str, Stream)>::new();
    for e in events {
        let sid = s(&e["sid"]);
        let session = s(&e["session"]);
        let at = n(&e["at"]);
        let origin = s(&e["origin"]);
        let action = s(&e["action"]);
        if sid.is_empty() || session.is_empty() || at <= 0 {
            streams.clear();
            continue;
        }
        if e["blind_break"] == true
            || (e["resumed"] == true && origin != "request")
            || streams.get(sid).is_some_and(|(old, _)| *old != session)
        {
            streams.remove(sid);
        }
        if e["linked"] == true || !list(&e["omit"]).is_empty() || e["boundary"] == "constraints" {
            streams.remove(sid);
            continue;
        }
        if origin == "request" {
            let correction = action == "correction";
            let labels =
                serde_json::from_value::<[u8; 2]>(e["workflow_v1"].clone()).unwrap_or_default();
            let state = &mut streams
                .entry(sid)
                .or_insert_with(|| (session, Stream::default()))
                .1;
            study.request(state, at, labels, correction);
            continue;
        }
        if e["reset"] == true || !matches!(origin, "tool" | "runner") {
            streams.remove(sid);
            continue;
        }
        if let Some((_, stream)) = streams.get_mut(sid) {
            let op = match action {
                "search" => 0,
                "inspect" => 1,
                "edit" => 2,
                "attempt" | "check" => 3,
                _ => 4,
            };
            let outcome = match (origin, action, s(&e["outcome"])) {
                ("runner", "check", "passed") => Some(true),
                ("runner", "check", "failed") => Some(false),
                _ => None,
            };
            study.operation(stream, at, op, outcome);
        }
    }
    json!({
        "shadow_only": true,
        "requests": study.requests,
        "multi_intent": study.combined,
        "phrase_expanded": study.expanded,
        "ahead": {
            "scored": study.ahead_scored,
            "hits": study.ahead_hits,
            "frequency_hits": study.ahead_base_hits
        },
        "first_operations": study.first,
        "methods": ["frequency", "priority", "keywords", "phrases"],
        "common": study.common,
        "common_hits": study.common_hits,
        "scored": study.scored,
        "hits": study.hits,
        "followups": {
            "pairs": study.pairs,
            "paired": study.paired,
            "paired_matched": study.paired_matched,
            "frequency_hits": study.base_matched,
            "issued": study.issued,
            "settled": study.settled,
            "matched": study.matched
        },
        "evidence": {
            "passed": study.passed,
            "failed": study.failed,
            "unknown": study.requests - study.passed - study.failed,
            "corrections": study.corrections
        }
    })
}

// Score the illustration with the same blind next-action window as a real report.
pub(crate) fn demo_hit(actual: &str) -> bool {
    let start = json!({"action":"check","at":0,"forecast":{"next":"inspect"}});
    let end = json!({"action":actual,"at":1});
    next_score(&Series::new(vec![&start, &end]))["hits"] == 1
}

fn next_score(seq: &Series) -> V {
    let (name, steps, seconds) = NEXT;
    let target = 0.75;
    timelines::score(seq, name, steps, seconds, target, "forecast")
}

fn checked(seq: &Series) -> V {
    let (mut passed, mut failed) = (0, 0);
    for e in &seq.events {
        if e["origin"] == "runner" && e["action"] == "check" {
            match s(&e["outcome"]) {
                "passed" => passed += 1,
                "failed" => failed += 1,
                _ => {}
            }
        }
    }
    json!({"passed":passed,"failed":failed})
}

// A frequent change of operation, never a claim that the transition helped.
fn recurring(seq: &Series) -> V {
    use crate::predict::learning::TOOLS;
    let mut pairs = std::collections::BTreeMap::new();
    for (i, e) in seq.events.iter().enumerate() {
        let Some(next) = seq.next(i, 1).next() else {
            continue;
        };
        let (a, b) = (s(&e["action"]), s(&next["action"]));
        if a != b
            && TOOLS.contains(&a)
            && TOOLS.contains(&b)
            && !session(e).is_empty()
            && (0..=NEXT.2).contains(&(n(&next["at"]) - n(&e["at"])))
        {
            let (count, first, multiple) = pairs.entry((a, b)).or_insert((0, session(e), false));
            *count += 1;
            *multiple |= *first != session(e);
        }
    }
    pairs
        .into_iter()
        .filter(|(_, (n, _, many))| *many && *n >= 3)
        .max_by_key(|(_, v)| v.0)
        .map(|((a, b), (count, _, _))| json!({"from":a,"to":b,"count":count}))
        .unwrap_or_default()
}

// Construct a fresh allowlist. Never forward raw host names, error messages or
// arbitrary nested fields from the store into a potentially shared summary.
fn summary(out: &V, events: &[V]) -> V {
    let mut result = json!({"version":env!("CARGO_PKG_VERSION"),"mode":"shadow",
        "window_days":out["window_days"],"eligible_events":out["eligible_events"],
        "excluded_events":out["excluded_events"],"by_host":{},"automatic_promotion":false});
    if let Some(coverage) = out.get("check_coverage") {
        result["check_coverage"] = coverage.clone();
    }
    let reused: i64 = HOSTS
        .into_iter()
        .chain(["human"])
        .map(|host| n(&out["shared_reuse"][host]["joined"]))
        .sum();
    result["coordination"] = json!({"shared_results":reused,"denied_reservations":n(&out["denied_reservations"]),"hour_buckets":168});
    for host in HOSTS {
        let c = &out["collection"][host];
        if c.is_null() {
            continue;
        }
        let seq = Series::new(events.iter().filter(|e| e["host"] == host).collect());
        let score = next_score(&seq);
        let best = ["repeat", "common"]
            .into_iter()
            .filter_map(|k| score["baseline"][k].as_f64())
            .reduce(f64::max);
        result["by_host"][host] = json!({
            "events":seq.events.len(),"collection":c["coverage"],
            "issued":score["issued"],"recurring":recurring(&seq),"learning":score["missing"],
            "checks":checked(&seq),
            "requests":n(&c["request"]),"tools":n(&c["tool"]),
            "exposed_requests":n(&c["exposed_requests"]),"complete_links":n(&c["complete_links"]),
            "outcome_withheld":n(&c["outcome_withheld"]),
            "source_offers":n(&c["source_context"]["offered"]),
            "sessions":score["sessions"],"graded":score["evaluated"],"hits":score["hits"],
            "accuracy":score["accuracy"],"baseline":best,
            "coverage":rate(n(&score["evaluated"]) as usize,n(&score["opportunities"]) as usize)
        });
        if let Some(usage) = out["turn_usage"].get(host) {
            result["by_host"][host]["turn_usage"] = usage.clone();
        }
        if let Some(metrics) = c.get("adaptive_shadow") {
            result["by_host"][host]["adaptive_shadow"] = metrics.clone();
        }
    }
    result
}

pub(crate) fn delivery_label(host: &str, request: bool, tool: bool) -> &'static str {
    match (request, tool) {
        (true, true) => "requests and tools observed",
        (true, false) if host == "hermes" => {
            "requests only · use an Umbra tool with an approved alias"
        }
        (true, false) => "requests only · check tool hooks after a file read",
        (false, _) => "no direct requests · start a thread in this checkout",
    }
}

pub(crate) fn summary_text(v: &V) -> String {
    use std::fmt::Write;
    let percent = |v: &V| {
        v.as_f64()
            .map(|x| format!("{:.1}%", 100. * x))
            .unwrap_or_else(|| "unmeasured".into())
    };
    let mut text = format!(
        "Umbra {} · weekly review · {} days\nEligible {} · excluded {}\n",
        s(&v["version"]),
        v["window_days"],
        v["eligible_events"],
        v["excluded_events"]
    );
    let _ = writeln!(
        text,
        "Shared results reused {} · reservations denied {} (retained hourly counts)",
        v["coordination"]["shared_results"], v["coordination"]["denied_reservations"]
    );
    for host in HOSTS {
        if let Some(c) = v["check_coverage"].get(host) {
            let _ = writeln!(
                text,
                "{host} · runner reports {} linked, {} unassigned · shell exits {} zero, {} nonzero, {} unknown (unverified)",
                n(&c["runner_recorded"]),
                n(&c["runner_unassigned"]),
                n(&c["shell_zero"]),
                n(&c["shell_nonzero"]),
                n(&c["shell_unknown"])
            );
        }
        let h = &v["by_host"][host];
        if h.is_null() {
            continue;
        }
        let detail = match s(&h["collection"]) {
            _ if n(&h["requests"]) == 0 && n(&h["exposed_requests"]) > 0 => {
                "requests observed outside blind scoring"
            }
            "linked_only" => "request linked after a tool · project unknown at submission",
            "boundary_only" => "turn boundaries only · open the checkout or name it explicitly",
            "no_operation" | "no_request" => {
                delivery_label(host, n(&h["requests"]) > 0, n(&h["tools"]) > 0)
            }
            "runner_only" => "test runner only",
            "excluded_only" => "no events qualified for scoring",
            "observed" => "request and operation activity",
            _ => "delivery unknown",
        };
        let _ = writeln!(
            text,
            "{host} · {detail}\n  Eligible requests {} · tool events {} · graded sessions {}",
            h["requests"], h["tools"], h["sessions"]
        );
        let _ = writeln!(
            text,
            "  Exposed requests {} · complete delayed links {} · outcomes withheld by advisory mode {}",
            h["exposed_requests"], h["complete_links"], h["outcome_withheld"]
        );
        for (arm, row) in h["turn_usage"].as_object().into_iter().flatten() {
            let _ = writeln!(
                text,
                "  {arm} · {} closed turns · {} observed tools · token receipts {}/{} · uncached {}",
                row["closed"],
                row["observed_tools"],
                row["measured"],
                row["closed"],
                row["uncached"]
                    .as_u64()
                    .map_or_else(|| "unknown".into(), |n| n.to_string())
            );
            if let Some(total) = row["observable_turns"].as_i64() {
                let choice = &row["shadow"]["prepare"];
                let _ = writeln!(
                    text,
                    "    Shadow · file overlap {}/{} observable turns · unknown read volume {} · scored prepare {} · above byte threshold {} · actual savings unknown",
                    n(&row["matched_turns"]),
                    total,
                    n(&row["unknown_volume_turns"]),
                    n(&choice["above_cost"]) + n(&choice["below_cost"]),
                    n(&choice["above_cost"])
                );
            }
        }
        if let Some(metrics) = h.get("adaptive_shadow") {
            let _ = writeln!(
                text,
                "  Shadow · {} outlines · {} bodies · {} graded · {} test leads · {} reuse candidates · projected bytes {} / {}",
                n(&metrics["outline"]),
                n(&metrics["bodies"]),
                n(&metrics["graded"]),
                n(&metrics["test_leads"]),
                n(&metrics["reuse_candidates"]),
                n(&metrics["selected_bytes"]),
                n(&metrics["body_bytes"])
            );
        }
        let _ = writeln!(
            text,
            "  Forecasts issued {} · verified checks {} passed, {} failed",
            h["issued"], h["checks"]["passed"], h["checks"]["failed"]
        );
        let pattern = &h["recurring"];
        if !pattern.is_null() {
            let _ = writeln!(
                text,
                "  Recurring change · {} → {} ({} times)",
                s(&pattern["from"]),
                s(&pattern["to"]),
                pattern["count"]
            );
        }
        if let Some(reason) = list(&h["learning"]).first() {
            let need = match s(reason) {
                "events" => "more eligible events",
                "scored" => "more graded forecasts",
                "sessions" => "more independent sessions",
                "coverage" => "broader forecast coverage",
                "accuracy" => "more correct forecasts",
                "lead_time" => "more lead time",
                _ => "a consistent advantage over simple baselines",
            };
            let _ = writeln!(text, "  Still learning · needs {need}");
        }
        if n(&h["source_offers"]) > 0 {
            let _ = writeln!(
                text,
                "  Source offers {} · savings unverified",
                h["source_offers"]
            );
        }
        if h["graded"] == 0 {
            text.push_str("  No next actions scored yet.\n");
        } else {
            let _ = writeln!(
                text,
                "  Next action {}/{} ({}) · best baseline {} · coverage {}",
                h["hits"],
                h["graded"],
                percent(&h["accuracy"]),
                percent(&h["baseline"]),
                percent(&h["coverage"])
            );
        }
    }
    if v["eligible_events"] == 0 {
        text.push_str("No eligible events. Check umbra status, client trust and hook delivery.\n");
    }
    text.push_str("Review before sharing. Small counts may reveal activity. Nothing sent.");
    text
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod contracts;
