//! Silent local observations. All persistent identifiers are keyed before entering step.
//! Live and cold predictions share the transition logic, never the database.
use crate::{
    Result,
    predict::token,
    store::{self, Scope},
};
use engine::EvidencePolicy;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value as V, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
pub(crate) mod assist;
mod context;
pub(crate) use context::fully_named;
mod decision;
pub(crate) mod engine;
mod forecast;
mod input;
mod resources;
mod selection;
mod shadow;
const DAY: i64 = 86400;
const REUSE_SECONDS: i64 = 120;
// Shared by live grading, multi-step learning, preview expiry and replay.
pub(crate) const NEXT: (&str, usize, i64) = ("next", 1, 30);
pub(crate) const WINDOWS: [(&str, usize, i64); 4] = [
    ("immediate", 1, 5),
    NEXT,
    ("workflow", 3, 300),
    ("session", 8, 3600),
];
pub(super) const USAGE_ARMS: [&str; 7] = [
    "ordinary",
    "source",
    "hint",
    "shadow_outline",
    "shadow_body",
    "shadow_reuse",
    "shadow_graded",
];
pub(crate) const TOOLS: [&str; 5] = ["search", "inspect", "edit", "attempt", "check"];
fn s(v: &V) -> &str {
    v.as_str().unwrap_or_default()
}
fn n(v: &V) -> i64 {
    v.as_i64().unwrap_or_default()
}
fn arr(v: &V) -> &[V] {
    v.as_array().map(Vec::as_slice).unwrap_or_default()
}
fn words(v: &V) -> Vec<&str> {
    arr(v).iter().filter_map(V::as_str).collect()
}
fn has(v: &V, k: &str) -> bool {
    arr(v).iter().any(|x| x == k)
}
// Compare only unexposed, pre-edit evidence in this turn. The existing
// recent-read cache owns all file identities. Equal length does not prove
// identical content, so a match can only be a shadow opportunity.
fn measure_work(work: &mut V, prior: &V, event: &V, action: &str, now: i64) {
    let ok = event["tool_ok"] == true;
    let search = action == "search" && ok;
    let pending = work["search"] == true;
    let fresh = arr(prior)
        .last()
        .filter(|read| age(now, &read[1], REUSE_SECONDS));
    if search {
        work["searches"] = json!(n(&work["searches"]) + 1);
        if !pending && work["ready"] == true && fresh.is_some() {
            // Predict reuse once per search run, before the next read is known.
            work["offers"] = json!(n(&work["offers"]) + 1);
        }
        if pending {
            work["chains"] = json!(n(&work["chains"]) + 1);
        }
    }
    work["search"] = json!(search);
    if search {
        return;
    }
    let bytes = n(&event["read_bytes"]);
    let complete = action == "inspect"
        && ok
        && event["partial"] != true
        && event["target"].is_string()
        && (1..=16_777_216).contains(&bytes);
    if complete {
        work["reads"] = json!(n(&work["reads"]) + 1);
        if work["ready"] == true
            && fresh.is_some_and(|read| read[0] == event["target"] && n(&read[2]) == bytes)
        {
            if pending {
                work["hits"] = json!(n(&work["hits"]) + 1);
            }
            work["repeats"] = json!(n(&work["repeats"]) + 1);
            work["bytes"] = json!(n(&work["bytes"]) + bytes);
        }
    }
    work["ready"] = json!(complete);
}

fn age(t: i64, v: &V, max: i64) -> bool {
    v.as_i64().is_some_and(|x| (t - max..=t).contains(&x))
}
fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(out, "{b:02x}");
    }
    out
}
// Preserve in-flight deduplication across upgrades. Unlike actor IDs, the
// compatibility fingerprint hashes structured arrays and booleans.
fn fingerprint(project: &[u8], data: V) -> Result<String> {
    use blake2::{
        Blake2bMac,
        digest::{Mac, consts::U16},
    };
    let mut mac = Blake2bMac::<U16>::new_from_slice(project).map_err(|_| "salt")?;
    mac.update(crate::encoding::canonical(&data).as_bytes());
    Ok(hex(&mac.finalize().into_bytes()))
}
fn id(project: &[u8], values: &[&str]) -> Result<String> {
    Ok(hex(&token(project, values)?))
}
pub(crate) fn worktree(project: &[u8], scope: &Scope) -> Result<String> {
    id(project, &["worktree", &scope.tree])
}
fn fallback<'a>(x: &'a str, y: &'a str) -> &'a str {
    if x.is_empty() { y } else { x }
}
fn append(v: &V, item: V, limit: usize) -> Vec<V> {
    let a = arr(v);
    let mut out = a[a.len().saturating_sub(limit - 1)..].to_vec();
    out.push(item);
    out
}

struct Frame<'a> {
    db: &'a Connection,
    project: &'a [u8],
    scope: &'a [u8],
    host: &'a str,
    t: i64,
}

pub fn replay(db: &Connection, e: &V) -> Result<V> {
    if db.path().is_some_and(|path| !path.is_empty()) {
        return Err("cold replay requires private memory".into());
    }
    let sid = s(&e["sid"]);
    if e["reset"] == true {
        db.execute("DELETE FROM streams WHERE actor=?", [sid])?;
    }
    let frame = Frame {
        db,
        project: b"replay",
        scope: b"fixture",
        host: s(&e["host"]),
        t: n(&e["at"]),
    };
    let refs: Vec<_> = arr(&e["refs"]).iter().map(|x| json!([x, ""])).collect();
    let mut input = json!({"action":e["action"],"intent":e["intent"],"needs":e["needs"],"refs":refs,
 "edits":e["edits"],"outcome":e["outcome"],"passed_profiles":e["passed_profiles"],"profile":e["profile"],"omit":e["omit"],"preferences":e["preferences"]});
    if e["tracked"] == true {
        input["current"] = json!([e["edits"][0], ""]);
    }
    Ok(frame
        .step(sid, &input, true)?
        .unwrap_or_else(|| json!({"candidate":{},"cold":[]})))
}

impl Frame<'_> {
    // A checkout can change HEAD (and change back) during a turn. Only
    // exposure crosses revision boundaries. Stop retires all sibling markers.
    fn other_exposure(&self, tree: &str, actor: &str, close: bool) -> Result<bool> {
        const ACTIVE: &str =
            "project=? AND host=? AND actor=? AND scope<>? AND seen BETWEEN ? AND ?
            AND json_extract(body,'$.worktree')=?
            AND json_extract(body,'$.closed')=0";
        let values = params![
            self.project,
            self.host,
            actor,
            self.scope,
            self.t - 3600,
            self.t,
            tree
        ];
        if close {
            self.db.execute(
                &format!(
                    "UPDATE streams SET body=json_set(body,'$.closed',json('true')) WHERE {ACTIVE}"
                ),
                values,
            )?;
            return Ok(false);
        }
        Ok(self.db.query_row(
            &format!("SELECT EXISTS(SELECT 1 FROM streams WHERE {ACTIVE} AND json_extract(body,'$.exposed')=1)"),
            values,
            |r| r.get(0),
        )?)
    }

    // Only existing open streams can carry an error to their next observation.
    // Do not advance seen, train on a failed read or create a new episode.
    fn tool_error(&self, actor: &str) -> Result<()> {
        self.db.execute(
            "UPDATE streams SET body=json_set(json_remove(body,'$.evidence.work.ready',
            '$.evidence.work.search'),'$.tool_error',?1)
            WHERE scope=?2 AND actor=?3 AND host=?4 AND seen BETWEEN ?1-300 AND ?1
            AND json_extract(body,'$.closed')=0 AND coalesce(json_extract(body,'$.exposed'),0)=0
            AND coalesce(json_extract(body,'$.tool_error'),0)<=?1",
            params![self.t, self.scope, actor, self.host],
        )?;
        Ok(())
    }

    fn close_meter(&self, st: &V, e: &V) -> Result<()> {
        let Self {
            db,
            project,
            t,
            host,
            ..
        } = *self;
        if let Some(arm) = st["meter"].as_str()
            && USAGE_ARMS.contains(&arm)
        {
            let cost = &e["cost"];
            let measured = cost.is_array();
            let mut rows = vec![
                ("turn", 1, i64::from(measured)),
                ("tools", n(&st["meter_tools"]), n(&st["meter_reads"])),
            ];
            if measured {
                rows.push(("cost", n(&cost[0]) + n(&cost[2]), n(&cost[1])));
            }
            if let Some(probe) = st.get("evidence")
                && st["exposed"] != true
                && crate::predict::context_allowed(db, project)?
            {
                if let Some(work) = probe.get("work")
                    && (n(&work["reads"]) > 0 || n(&work["searches"]) > 0)
                {
                    let repeats = n(&work["repeats"]);
                    rows.push(("reads", repeats, n(&work["reads"])));
                    rows.push(("prior_read", n(&work["hits"]), n(&work["offers"])));
                    rows.push(("searches", n(&work["chains"]), n(&work["searches"])));
                    if repeats > 0 {
                        rows.push(("revisit", 1, n(&work["bytes"])));
                        if measured {
                            rows.push(("revisit_cost", 1, n(&cost[0]) + n(&cost[2]) - n(&cost[1])));
                        }
                    }
                }
                if probe["observed"] == true && probe["callers"].is_array() {
                    rows.push(("caller_read", i64::from(probe["direct_read"] == true), 1));
                    rows.push(("other_read", i64::from(probe["other_read"] == true), 1));
                }
                if probe["observed"] == true && probe["nn"].is_array() {
                    rows.push(("neural", i64::from(probe["nn_hit"] == true), 1));
                }
                if probe["observed"] == true && probe["files"].is_array() {
                    let files = arr(&probe["files"]);
                    let matched = files.iter().filter(|f| f[2] == true);
                    let hits = matched.clone().count() as i64;
                    let bytes: i64 = matched.map(|f| n(&f[1])).sum();
                    // Count the largest confirmed read per file. Ranges can overlap.
                    let confirmed: i64 = files.iter().map(|f| n(&f[3])).sum();
                    let unknown = files.iter().any(|f| f[2] == true && n(&f[3]) == 0);
                    let trial = i64::from(probe["trial"] == true);
                    rows.push(("trial", trial, 1));
                    rows.push(("confirmed", confirmed, i64::from(unknown)));
                    if !unknown {
                        let win = i64::from(confirmed >= EvidencePolicy::cost(n(&probe["bytes"])));
                        if let Some(band @ 1..=3) = probe["band"].as_u64() {
                            rows.push((
                                ["", "read1", "read2", "read3"][band as usize],
                                win,
                                1 - win,
                            ));
                        }
                        if let Some(choice @ ("cold" | "hold" | "prepare")) =
                            probe["choice"].as_str()
                        {
                            let key = match choice {
                                "prepare" => "read_prepare",
                                "hold" => "read_hold",
                                _ => "read_cold",
                            };
                            rows.push((key, win, 1 - win));
                        }
                    }
                    rows.extend([
                        ("overlap", i64::from(hits > 0), 1),
                        ("files", hits, files.len() as i64),
                        ("volume", bytes, n(&probe["bytes"])),
                    ]);
                }
            }
            buckets(
                db,
                project,
                t,
                rows.into_iter()
                    .map(|(metric, a, b)| (format!("{metric}:{arm}:{host}"), a, b)),
            )?;
        }
        Ok(())
    }

    // Use the same expiring, project-scoped counters as turn accounting.
    // Exclude this hour even when a concurrent turn already closed.
    fn evidence_policy(&self, arm: &str, band: usize) -> Result<&'static str> {
        let mut votes = [[0, 0]; 4];
        if band > 0 && self.db.table_exists(None, "delivery")? {
            let mut q = self.db.prepare(
                "SELECT sum(accepted <= 2*rejected),sum(accepted > 2*rejected) FROM delivery
                 WHERE project=? AND host=? AND hour BETWEEN ? AND ?",
            )?;
            let hour = self.t / 3600;
            for (i, vote) in votes.iter_mut().enumerate().skip(1) {
                let key = format!("read{i}:{arm}:{}", self.host);
                *vote = q.query_row(params![self.project, key, hour - 167, hour - 1], |row| {
                    Ok([
                        row.get::<_, Option<i64>>(0)?.unwrap_or(0),
                        row.get::<_, Option<i64>>(1)?.unwrap_or(0),
                    ])
                })?;
            }
        }
        Ok(EvidencePolicy::fit(votes, band))
    }

    fn step(&self, actor: &str, e: &V, replay: bool) -> Result<Option<V>> {
        let Self {
            db,
            project,
            scope,
            host,
            t,
        } = *self;
        let action = s(&e["action"]);
        let intent = s(&e["intent"]);
        let profile = s(&e["profile"]);
        let outcome = s(&e["outcome"]);
        let origin = s(&e["origin"]);
        let request = s(&e["request"]);
        let restart = e["restart"] == true;
        let linked = origin == "linked";
        let continuing = origin != "request" && !linked;
        let unknown = id(project, &["unassigned", host])?;
        // A runner receipt can be attributed only when exactly one stream matches.
        let inferred;
        let actor = if actor.is_empty() {
            let mut q=db.prepare("SELECT actor FROM streams WHERE scope=? AND host=? AND actor<>? AND seen BETWEEN ? AND ? AND json_extract(body,'$.closed')=0 LIMIT 2")?;
            inferred = q
                .query_map(params![scope, host, unknown, t - 3600, t], |r| {
                    r.get::<_, String>(0)
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            if inferred.len() == 1 {
                &inferred[0]
            } else {
                &unknown
            }
        } else {
            actor
        };
        let assigned = actor != unknown;
        if action == "check" && !assigned {
            return Ok(None);
        }
        let row = db
            .query_row(
                "SELECT seen,body FROM streams WHERE scope=? AND actor=?",
                params![scope, actor],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?)),
            )
            .optional()?;
        let mut st = json!({});
        let mut seen = 0;
        if let Some((at, body)) = row {
            if at > t {
                return Ok(None);
            }
            if at >= t - 3600 {
                st = serde_json::from_str(&body)?;
                seen = at;
            }
        }
        if st["closed"] == true && st["exposed"] == true {
            st = json!({});
        }
        if !replay
            && assigned
            && (action == "stop" || st["exposed"] != true)
            && let Some(tree) = e["worktree"].as_str()
            && self.other_exposure(tree, actor, action == "stop")?
        {
            st = json!({"exposed":true});
        }
        if action == "start" && st["goal"].is_string() && e["omit"].is_null() {
            return Ok(None);
        }
        if action == "stop" {
            if st["goal"].is_string() && st["closed"] != true {
                if assigned && !replay && st["exposed"] != true {
                    st["follow"] = self.follow(&st)?;
                    st.as_object_mut().ok_or("state")?.remove("decision");
                    if !st["follow"].is_null() {
                        st["decision"] = self.issue(
                            "request",
                            s(&st["request"]),
                            arr(&st["seq"]).last().map(s).unwrap_or(""),
                            &st["omit"],
                            s(&st["follow"]["context"]),
                            has(&st["gaps"], "check"),
                        )?;
                    }
                }
                if !replay && assigned {
                    self.close_meter(&st, e)?;
                }
                st.as_object_mut().ok_or("state")?.remove("evidence");
                st["closed"] = json!(true);
                if let Some(obj) = st["shadow"].as_object_mut() {
                    obj.remove("probe");
                }
                db.execute(
                    "UPDATE streams SET body=? WHERE scope=? AND actor=?",
                    params![st.to_string(), scope, actor],
                )?;
            }
            return Ok(None);
        }
        // Only compare keyed call identities within the same live stream.
        // Separate tool calls on the same file can arrive in the same second.
        let identified = !replay
            && assigned
            && matches!(action, "edit" | "inspect" | "search")
            && e["call"].is_string();
        if identified && st["closed"] != true && has(&st["calls"], s(&e["call"])) {
            return Ok(None);
        }
        if linked || (st["closed"] == true && origin != "request") {
            st = if st["exposed"] == true {
                json!({"exposed":true})
            } else {
                json!({})
            };
        }
        let omit = if !e["omit"].is_null() {
            e["omit"].clone()
        } else {
            st.get("omit").cloned().unwrap_or(json!([]))
        };
        let mut refs = arr(&e["refs"]).to_vec();
        let edits = &e["edits"];
        let current = &e["current"];
        let fp = if replay {
            String::new()
        } else {
            fingerprint(
                project,
                json!([
                    action,
                    e["intent"],
                    e["needs"],
                    refs,
                    edits,
                    outcome,
                    profile,
                    current,
                    omit,
                    if linked {
                        json!([])
                    } else {
                        e["preferences"].clone()
                    },
                    e.get("comparison").unwrap_or(&e["request"]),
                    restart
                ]),
            )?
        };
        let fp = if !replay && action == "inspect" && e["requested"].is_string() {
            fingerprint(project, json!([fp, "requested", e["requested"]]))?
        } else if !replay && action == "inspect" && e["target"].is_string() {
            // A range or changed byte count is a new observation, even
            // when the client omits call IDs and both reads share a second.
            fingerprint(
                project,
                json!([fp, e["target"], e["partial"], e["read_bytes"], e["tool_ok"]]),
            )?
        } else {
            fp
        };
        if !replay
            && !identified
            && action != "check"
            && st["closed"] != true
            && st["last"] == fp
            && t - seen <= 1
        {
            return Ok(None);
        }
        let settlement = if replay {
            None
        } else {
            assist::settle(&st, e, t)
        };
        let delivered = !replay && e["context_sent"] == true;
        let (trial, hint) =
            if !delivered && !replay && assigned && origin == "request" && st["exposed"] != true {
                self.trial(e).unwrap_or((V::Null, None))
            } else {
                (V::Null, None)
            };
        let exposed = delivered || st["exposed"] == true || hint.is_some();
        let blind = assigned && !exposed;
        // Grade a closed turn before dropping its state at the next task boundary.
        let mut follow = V::Null;
        let mut decision = V::Null;
        if blind && !replay {
            if origin == "request" && !restart {
                follow =
                    self.resolve_follow(&st["follow"], &e["request"], action == "correction")?;
            }
            if !st["decision"].is_null() {
                if origin == "request"
                    && !follow.is_null()
                    && !request.is_empty()
                    && action != "correction"
                {
                    decision = self.resolve(&st["decision"], request)?;
                } else if st["closed"] != true && TOOLS.contains(&action) && origin != "request" {
                    decision = self.resolve(&st["decision"], action)?;
                }
            }
        }
        let previous = fallback(s(&st["goal"]), "unknown");
        let changed = !intent.is_empty() && previous != "unknown" && previous != intent;
        let boundary = if restart {
            "task"
        } else if action == "correction" {
            "correction"
        } else if changed {
            "goal"
        } else if origin == "request" && st["closed"] == true && !request.is_empty() {
            "task"
        } else if st != json!({}) && omit != st["omit"] {
            "constraints"
        } else {
            ""
        };
        if !boundary.is_empty() {
            st = json!({"exposed":exposed});
        }
        // Learn only transitions with an observable successor. Previewed streams
        // retain their exposure marker across resets until the turn closes.
        let old = fallback(s(&st["goal"]), "unknown");
        let goal = fallback(intent, old);
        let signal = fallback(outcome, action);
        if blind && action != "start" {
            for ctx in forecast::contexts(&st["seq"]) {
                self.learn(old, &ctx, action)?;
            }
            let trail = arr(&st["trail"]);
            for (name, steps, seconds) in WINDOWS.into_iter().filter(|&(_, steps, _)| steps > 1) {
                if trail.len() >= steps {
                    let past = &trail[trail.len() - steps];
                    if age(t, &past[0], seconds) {
                        self.learn(s(&past[1]), &format!("{name}/{}", s(&past[2])), action)?;
                    }
                }
            }
        }
        let (mut scores, mut pending) = forecast::settle(&st["pending"], action, edits, t)?;
        let mut gaps = vec![];
        if action == "edit" {
            gaps.extend(["check", "review"]);
        }
        for g in words(&st["gaps"]).into_iter().chain(words(&e["needs"])) {
            if !has(&omit, g) && !gaps.contains(&g) {
                gaps.push(g);
            }
        }
        let expected = s(&st["profile"]);
        let matched = !expected.is_empty()
            && (profile == expected
                || (profile == "group" && has(&e["passed_profiles"], expected)));
        if action == "check" {
            if outcome == "passed" && matched {
                gaps.retain(|g| *g != "check");
            } else if !gaps.contains(&"check") {
                gaps.insert(0, "check");
            }
        }
        let direct = refs.len();
        let last_edit = if action == "edit" {
            self.companions(goal, &st["last_edit"], current, &mut refs, !blind)?
        } else {
            st.get("last_edit").cloned().unwrap_or(json!([]))
        };
        let resources = if blind && (continuing || linked) && arr(&omit).is_empty() {
            resources::rank(
                &st["resources"],
                action,
                current,
                edits,
                t,
                &mut refs,
                &mut scores,
            )
        } else {
            V::Null
        };
        let (history, branches) = if blind {
            self.paths(goal, &st["history"], action, signal, &omit)?
        } else {
            (json!([]), json!([]))
        };
        let trail = append(&st["trail"], json!([t, goal, signal]), 8);
        let seq = json!(append(&st["seq"], json!(signal), 3));
        let (mut picks, mut why) = self.forecast(goal, &seq, &gaps, !refs.is_empty(), &omit)?;
        // A validated late link starts at the observed operation. Forecast only
        // its successor, never grant credit for the tool that located the repo.
        let mut selection = if blind && (continuing || linked) {
            selection::advance(
                &st["selection"],
                action,
                t,
                &omit,
                &mut picks,
                &mut why,
                &mut scores,
            )
        } else {
            V::Null
        };
        // Leave the rolling selector as a paired control. An abstention or an
        // explicit constraint always takes precedence over adaptive ranking.
        if selection.is_object()
            && arr(&omit).is_empty()
            && let Some(next) =
                self.adapt(&st["selection"], &mut selection, goal, outcome, &mut scores)?
            && picks["next"] != next
        {
            picks["next"] = json!(next);
            why[next] = json!(["adaptive tool ranking"]);
        }
        let files: Vec<_> = refs.iter().map(|v| &v[0]).collect();
        let mut prediction = picks.clone();
        if !files.is_empty() {
            prediction["file"] = json!(files);
        }
        let expected_profile = if action == "check" {
            expected
        } else {
            fallback(profile, expected)
        };
        if !expected_profile.is_empty() {
            prediction["profile"] = json!(expected_profile);
        }
        let mut shadow = json!({});
        if !replay {
            let mut experiment = json!({});
            if blind {
                let eligible = action == "edit" && !current.is_null() && arr(edits).len() == 1
                    || origin == "request"
                        && direct != 0
                        && has(&e["needs"], "check")
                        && !has(&omit, "check");
                let prior = if st["closed"] == true || origin == "request" {
                    &V::Null
                } else {
                    &st["shadow"]
                };
                (shadow, experiment) = self.advance(prior, e, goal, eligible)?;
            }
            let issued: Vec<_> = [
                "next",
                "immediate",
                "workflow",
                "session",
                "file",
                "profile",
            ]
            .into_iter()
            .filter(|k| !prediction[*k].is_null())
            .collect();
            scores["issued"] = json!(issued);
            let origin_label = if linked {
                "tool"
            } else if !origin.is_empty() {
                origin
            } else if action == "check" {
                "runner"
            } else if TOOLS.contains(&action) {
                "tool"
            } else {
                "request"
            };
            // Keep only categorical inputs known at issue time for chronological replay.
            let mut v = json!({
                "decision_v": 1,
                "sid": id(project,&[&hex(scope),actor])?,
                "session": id(project,&[actor])?,
                "intent": e["intent"],
                "needs": e["needs"],
                "omit": omit,
                "refs": files[..direct],
                "edits": edits,
                "profile": profile,
                "tracked": !current.is_null(),
                "preferences": e["preferences"],
                "forecast": prediction,
                "reset": linked||!boundary.is_empty()||st==json!({}),
                "assigned": assigned,
                "transition": changed,
                "branches": branches,
                "boundary": boundary,
                "origin": origin_label
            });
            if blind
                && origin_label == "tool"
                && arr(&omit).is_empty()
                && let Some(tag) = e.get("base_tag")
            {
                v["base_tag"] = tag.clone();
            }
            if origin_label == "tool" && assigned {
                if e["limited"] == true {
                    v["limited"] = json!(true);
                }
                // A tool can be measured at a boundary without crediting an
                // earlier failure or supplying a label across a reset.
                if e["tool_ok"] == true {
                    v["tool_ok"] = json!(true);
                } else if let Some(reply) = e.get("reply") {
                    v["reply"] = reply.clone();
                }
                if !linked
                    && v["reset"] != true
                    && st["tool_error"]
                        .as_i64()
                        .is_some_and(|at| (t - 30..=t).contains(&at))
                {
                    v["after_tool_error"] = json!(true);
                }
            }
            if origin == "request"
                && let Some(labels) = e.get("workflow_v1")
            {
                v["workflow_v1"] = labels.clone();
            }
            if origin == "request"
                && let Some(route) = e.get("context_v1")
            {
                v["context_v1"] = route.clone();
                if let Some(plan) = e.get("context_v2") {
                    v["context_v2"] = plan.clone();
                    if let Some(files) = e["callers"].as_array() {
                        v["caller_counts"] =
                            json!([files.len(), files.iter().filter(|f| f[1] == true).count()]);
                    }
                    if let Some(picks) = e["nn"].as_array() {
                        v["nn_count"] = json!(picks.len());
                    }
                    if let Some(metrics) = e.get("projection") {
                        v["projection"] = metrics.clone();
                    }
                    if delivered {
                        v["context_sent"] = json!(true);
                        v["context_bytes"] = e["context_bytes"].clone();
                    }
                }
            }
            if action == "inspect"
                && let Some(target) = e["target"].as_str()
            {
                v["observed"] = json!([target]);
            } else if let Some(requested) = e.get("requested") {
                v["requested"] = requested.clone();
            }
            if action == "search"
                && let Some(focus) = e["focus"].as_str()
            {
                v["focus"] = json!(focus);
            }
            if let Some(profiles) = e.get("passed_profiles") {
                v["passed_profiles"] = profiles.clone();
            }
            if let Some(route) = e.get("route") {
                v["route"] = route.clone()
            }
            if let Some(choice) = e.get("comparison") {
                v["comparison"] = choice.clone();
            }
            if st["closed"] == true {
                v["resumed"] = json!(true);
            }
            if !continuing {
                v["turn_start"] = json!(true);
            }
            if linked {
                v["linked"] = json!(true);
                if e["boundary_only"] == true {
                    v["boundary_only"] = json!(true);
                } else if e["complete_link"] == true {
                    v["complete_link"] = json!(true);
                }
            } else if origin == "request" {
                v["channel"] = json!(e["channel"] == true);
            }
            if !decision.is_null() {
                v["decision"] = decision;
            }
            if experiment != json!({}) {
                v["experiment"] = experiment;
            }
            if !follow.is_null() {
                v["follow"] = follow;
            }
            if trial.is_object() {
                scores["assist"] = json!([trial["goal"], null, t, trial["arm"], trial["pick"]]);
            } else if let Some(sample) = settlement {
                scores["assist"] = sample;
            }
            scores["v3"] = v;
            db.execute(
                "INSERT INTO episodes VALUES(?,?,?,?,?,?,?,?)",
                params![
                    project,
                    host,
                    goal,
                    action,
                    outcome,
                    t,
                    scores.to_string(),
                    exposed
                ],
            )?;
        }
        if picks != json!({}) || !files.is_empty() {
            pending.push(json!({"at":t,"steps":0,"picks":picks,"base":action,"refs":files}));
        }
        let observed = match action {
            "check" if !matched => "inconclusive",
            "check" => outcome,
            "edit" => "",
            _ => s(&st["observed_check"]),
        };
        let mut data = json!({
            "goal": goal,
            "history": history,
            "branches": branches,
            "omit": omit,
            "trail": trail,
            "gaps": gaps,
            "seq": seq,
            "last": fp,
            "refs": refs,
            "direct": direct,
            "last_edit": last_edit,
            "profile": expected_profile,
            "observed_check": observed,
            "picks": picks,
            "why": why,
            "pending": pending[pending.len().saturating_sub(8)..],
            "closed": false,
            "exposed": exposed
        });
        if !replay && assigned {
            if origin == "request"
                && e["context_v2"].is_number()
                && matches!(s(&e["route"]), "UserPromptSubmit" | "PreInvocation")
            {
                data["meter"] = json!(if delivered {
                    "source"
                } else if exposed {
                    "hint"
                } else if e["context_v2"] == 16 {
                    "shadow_reuse"
                } else if e["projection"][2] == 1 {
                    "shadow_outline"
                } else if e["projection"][2] == 2 {
                    "shadow_graded"
                } else if e["projection"].is_array() {
                    "shadow_body"
                } else {
                    "ordinary"
                });
                if !exposed && e["proposed"].is_array() {
                    let bytes = n(&e["projection"][1]);
                    let source = arr(&e["proposed"]).iter().map(|file| n(&file[1])).sum();
                    let band = EvidencePolicy::band(source, bytes);
                    let choice = self.evidence_policy(s(&data["meter"]), band)?;
                    data["evidence"] = json!({"files":e["proposed"],"bytes":bytes,"band":band,"choice":choice,"trial":EvidencePolicy::trial(choice,band)});
                }
                if !exposed && crate::predict::context_allowed(db, project)? {
                    data["evidence"]["work"] = json!({});
                    for field in ["nn", "callers"] {
                        if e[field].is_array() {
                            data["evidence"][field] = e[field].clone();
                        }
                    }
                }
            } else if continuing && st["closed"] != true && st["meter"].is_string() {
                if !exposed
                    && !restart
                    && e["limited"] != true
                    && action != "correction"
                    && let Some(mut probe) = st.get("evidence").cloned()
                {
                    if action == "edit" {
                        probe["frozen"] = json!(true);
                    } else if probe["frozen"] != true
                        && let Some(work) = probe.get_mut("work")
                    {
                        measure_work(work, &st["recent_reads"], e, action, t);
                    }
                    if probe["frozen"] != true
                        && action == "inspect"
                        && e["tool_ok"] == true
                        && e["target"].is_string()
                    {
                        probe["observed"] = json!(true);
                        if let Some(file) =
                            arr(&probe["callers"]).iter().find(|f| f[0] == e["target"])
                        {
                            let key = if file[1] == true {
                                "direct_read"
                            } else {
                                "other_read"
                            };
                            probe[key] = json!(true);
                        }
                        if arr(&probe["nn"]).contains(&e["target"]) {
                            probe["nn_hit"] = json!(true);
                        }
                        for file in probe["files"].as_array_mut().into_iter().flatten() {
                            if file[0] == e["target"] {
                                file[2] = json!(true);
                                let size = n(&e["read_bytes"]);
                                if size > n(&file[3]) && size <= n(&file[1]) {
                                    let fields = file.as_array_mut().ok_or("file")?;
                                    fields.truncate(3);
                                    fields.push(json!(size));
                                }
                            }
                        }
                    }
                    data["evidence"] = probe;
                }
                data["meter"] = st["meter"].clone();
                data["meter_tools"] = json!(
                    n(&st["meter_tools"]) + i64::from(TOOLS.contains(&action) && action != "check")
                );
                data["meter_reads"] = json!(n(&st["meter_reads"]) + i64::from(action == "inspect"));
            }
        }
        if resources.is_object() {
            data["resources"] = resources;
        }
        if !selection.is_null() {
            data["selection"] = selection;
        }
        if !replay {
            if assigned
                && !exposed
                && action != "edit"
                && action != "correction"
                && e["limited"] != true
                && st["tool_error"].is_null()
                && matches!(host, "codex" | "antigravity")
            {
                let mut reads: Vec<_> = arr(&st["recent_reads"])
                    .iter()
                    .filter(|r| age(t, &r[1], REUSE_SECONDS))
                    .cloned()
                    .collect();
                if action == "inspect" && e["target"].is_string() {
                    // Even a partial follow-up invalidates the older whole-file assumption.
                    reads.retain(|r| r[0] != e["target"]);
                    if e["tool_ok"] == true
                        && e["partial"] != true
                        && crate::predict::context_allowed(db, project)?
                    {
                        reads.push(json!([e["target"], t, e["read_bytes"]]));
                    }
                }
                if !reads.is_empty() {
                    data["recent_reads"] = json!(&reads[reads.len().saturating_sub(8)..]);
                }
            }
            let targets = if !arr(edits).is_empty() {
                words(edits)
            } else if direct > 0 {
                files[..direct].iter().map(|x| s(x)).collect()
            } else if continuing {
                words(&st["targets"])
            } else {
                vec![]
            };
            data["targets"] = json!(targets[..targets.len().min(3)]);
            data["shadow"] = shadow;
            if identified {
                data["calls"] = json!(append(&st["calls"], e["call"].clone(), 8));
            } else if continuing && st["calls"].is_array() {
                data["calls"] = st["calls"].clone();
            }
            if host == "antigravity" {
                let submission = if continuing {
                    &st["submission"]
                } else {
                    &e["submission"]
                };
                if submission.is_string() {
                    data["submission"] = submission.clone();
                }
            }
            if host == "antigravity" && TOOLS.contains(&action) {
                data["last_operation"] = json!(true);
            }
            if trial.is_object() {
                data["trial"] = trial;
            }
            if let Some(tree) = e.get("worktree") {
                data["worktree"] = tree.clone();
            }
            data["assigned"] = json!(assigned);
            data["request_seen"] =
                json!(!continuing || st["request_seen"] == true && st["closed"] != true);
            data["edited"] = json!(action == "edit" || continuing && st["edited"] == true);
            data["request"] = if continuing {
                st["request"].clone()
            } else {
                e["request"].clone()
            };
            if blind && (origin == "request" || TOOLS.contains(&action)) {
                data["decision"] = self.issue(
                    if origin == "request" {
                        "interaction"
                    } else {
                        "agent"
                    },
                    goal,
                    if continuing {
                        action
                    } else {
                        fallback(request, action)
                    },
                    &omit,
                    fallback(observed, "none"),
                    gaps.contains(&"check"),
                )?;
            }
        }
        db.execute(
            "INSERT OR REPLACE INTO streams VALUES(?,?,?,?,?,?)",
            params![project, scope, actor, host, t, data.to_string()],
        )?;
        Ok(Some(
            json!({"candidate":prediction,"cold":branches,"hint":hint}),
        ))
    }

    fn trim(&self) -> Result<()> {
        let db = self.db;
        let t = self.t;
        for (name, limit, ttl) in [
            ("predictor", 128, 7 * DAY),
            ("streams", 512, 3600),
            ("episodes", 16000, 7 * DAY),
            ("patterns", 16000, 90 * DAY),
        ] {
            if name == "predictor" && !db.table_exists(None, name)? {
                continue;
            }
            for (filter, at) in [("seen<? ORDER BY seen", t - ttl), ("seen>?", t + 1)] {
                db.execute(&format!("DELETE FROM {name} WHERE rowid IN (SELECT rowid FROM {name} WHERE {filter} LIMIT 64)"),[at])?;
            }
            let count: i64 =
                db.query_row(&format!("SELECT count(*) FROM {name}"), [], |r| r.get(0))?;
            if count > limit {
                db.execute(&format!("DELETE FROM {name} WHERE rowid IN (SELECT rowid FROM {name} ORDER BY seen,rowid LIMIT ?)"),[count-limit+16])?;
            }
        }
        Ok(())
    }

    fn delivery(&self, accepted: i64, rejected: i64) -> Result<()> {
        bucket(self.db, self.project, self.host, self.t, accepted, rejected)
    }
}

// Use the same bounded, forgettable hourly buckets without changing the
// episode schema or counting a follower as a second test execution.
pub(crate) fn reuse(
    home: &Path,
    user: &Path,
    policy: &str,
    scope: &Scope,
    host: &str,
    report: &V,
) -> Result<()> {
    if !matches!(
        host,
        "human" | "codex" | "antigravity" | "hermes" | "claude"
    ) || crate::predict::excluded(home, user, policy, &scope.root)
    {
        return Ok(());
    }
    let rows = report["results"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(report));
    let mut seen = BTreeSet::new();
    let mut passed = 0;
    let mut failed = 0;
    for row in rows {
        let Some(id) = row["id"].as_i64().filter(|id| *id > 0) else {
            continue;
        };
        if row["source"] != "observed"
            || !matches!(s(&row["profile"]), "node" | "go" | "python")
            || !seen.insert(id)
        {
            continue;
        }
        match (s(&row["state"]), row["exit"].as_i64()) {
            ("passed", Some(0)) if n(&row["tests"]) > 0 && row["skipped"] == 0 => passed += 1,
            ("failed", Some(1)) => failed += 1,
            _ => {}
        }
    }
    if passed + failed == 0 {
        return Ok(());
    }
    counter(home, scope, &format!("reuse:{host}"), passed, failed)
}

// Only a concrete reservation denial qualifies. Never persist the denied path or reason.
pub(crate) fn denied(home: &Path, user: &Path, policy: &str, scope: &Scope) -> Result<()> {
    if crate::predict::excluded(home, user, policy, &scope.root) {
        return Ok(());
    }
    counter(home, scope, "reservation:denied", 1, 0)
}

fn counter(home: &Path, scope: &Scope, key: &str, accepted: i64, rejected: i64) -> Result<()> {
    let mut conn = store::open(home, "predict", store::uid())?;
    let db = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let salt: Option<Vec<u8>> = db
        .query_row("SELECT salt FROM meta WHERE NOT paused", [], |r| r.get(0))
        .optional()?;
    if let Some(salt) = salt {
        bucket(
            &db,
            &token(&salt, &[&scope.project])?,
            key,
            store::now()? as i64,
            accepted,
            rejected,
        )?;
    }
    db.commit()?;
    Ok(())
}
fn bucket(
    db: &Connection,
    project: &[u8],
    host: &str,
    t: i64,
    accepted: i64,
    rejected: i64,
) -> Result<()> {
    buckets(db, project, t, [(host, accepted, rejected)])
}

// All metrics for one close share a transaction and a single retention pass.
fn buckets<S: AsRef<str>>(
    db: &Connection,
    project: &[u8],
    t: i64,
    rows: impl IntoIterator<Item = (S, i64, i64)>,
) -> Result<()> {
    let hour = t / 3600;
    db.execute_batch("CREATE TABLE IF NOT EXISTS delivery(project BLOB,host TEXT,hour INTEGER,accepted INTEGER,rejected INTEGER,PRIMARY KEY(project,host,hour))")?;
    let mut write=db.prepare("INSERT INTO delivery VALUES(?,?,?,?,?) ON CONFLICT(project,host,hour) DO UPDATE SET accepted=accepted+excluded.accepted,rejected=rejected+excluded.rejected")?;
    for (host, a, b) in rows {
        write.execute(params![project, host.as_ref(), hour, a, b])?;
    }
    db.execute(
        "DELETE FROM delivery WHERE hour<=? OR hour>?",
        params![hour - 168, hour],
    )?;
    // Retire complete cohorts so token totals and denominators expire together.
    while db.query_row("SELECT count(*) FROM delivery", [], |row| {
        row.get::<_, i64>(0)
    })? > 2048
    {
        db.execute("DELETE FROM delivery WHERE (project,hour) IN
        (SELECT project,hour FROM delivery GROUP BY project,hour ORDER BY hour,count(*) DESC,project LIMIT 1)",[])?;
    }
    Ok(())
}
pub(crate) use decision::labels;
pub use input::observe;
pub(crate) use input::task_start;
#[cfg(test)]
mod tests;

#[test]
fn evidence_training_is_local_lagged_and_expires() -> Result<()> {
    let db = Connection::open_in_memory()?;
    let mut frame = Frame {
        db: &db,
        project: b"p",
        scope: b"tree",
        host: "codex",
        t: 30 * 3600,
    };
    let arm = "shadow_body";
    for hour in 14..30 {
        bucket(&db, b"p", "oracle2:shadow_body:codex", hour * 3600, 90, 1)?;
    }
    let vote = "read2:shadow_body:codex";
    assert_eq!(frame.evidence_policy(arm, 2)?, "cold");
    for hour in 15..=30 {
        bucket(&db, b"p", vote, hour * 3600, 90, 1)?;
    }
    assert_eq!(frame.evidence_policy(arm, 2)?, "cold");
    frame.t += 3600;
    assert_eq!(frame.evidence_policy(arm, 2)?, "prepare");
    assert_eq!(frame.evidence_policy("shadow_outline", 2)?, "cold");
    assert_eq!(frame.evidence_policy(arm, 3)?, "cold");
    frame.host = "antigravity";
    assert_eq!(frame.evidence_policy(arm, 2)?, "cold");
    frame.host = "codex";
    frame.project = b"other";
    assert_eq!(frame.evidence_policy(arm, 2)?, "cold");
    frame.project = b"p";
    for hour in 31..=46 {
        bucket(&db, b"p", vote, hour * 3600, 0, 1)?;
    }
    frame.t = 47 * 3600;
    assert_eq!(frame.evidence_policy(arm, 2)?, "hold");
    frame.t += 168 * 3600;
    assert_eq!(frame.evidence_policy(arm, 2)?, "cold");
    Ok(())
}

#[test]
fn delivery_retains_complete_cohorts() -> Result<()> {
    let db = Connection::open_in_memory()?;
    buckets(&db, b"old", 3600, [("turn", 1, 1), ("cost", 100, 20)])?;
    buckets(&db, b"new", 7200, (0..2047).map(|i| (i.to_string(), 1, 1)))?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM delivery", [], |r| r.get::<_, i64>(0))?,
        2047
    );
    Ok(())
}
