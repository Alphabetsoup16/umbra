//! Bounded, request-level recommendation trial. Only fixed vocabulary leaves the store.
use super::*;
const MIN: usize = 30;
const DAYS: usize = 3;
const LABELS: [&str; 7] = [
    "search", "inspect", "go", "node", "python", "edit", "attempt",
];
pub(super) const GOALS: [&str; 6] = [
    "locate",
    "compare",
    "debug",
    "review",
    "implement",
    "verify",
];

pub(crate) fn enabled(db: &Connection) -> Result<bool> {
    Ok(db.table_exists(None, "assistance")?
        && db.query_row("SELECT enabled FROM assistance WHERE id=1", [], |r| {
            r.get::<_, i64>(0)
        })? == 1)
}
#[cfg(test)]
use crate::store::prediction::configure;
// Count only the first observed operation following an eligible direct request.
// Keep abandoned requests, exposure and holds visible in the denominator.
pub(super) fn settle(st: &V, e: &V, t: i64) -> Option<V> {
    let trial = &st["trial"];
    if !trial.is_object()
        || st["closed"] == true
        || !age(t, &trial["at"], 300)
        || !TOOLS.contains(&s(&e["action"]))
        || matches!(s(&e["origin"]), "request" | "linked")
    {
        return None;
    }
    let op = if e["action"] == "check" {
        if !matches!(s(&e["outcome"]), "passed" | "failed") {
            return None;
        }
        s(&e["profile"])
    } else {
        s(&e["action"])
    };
    LABELS
        .contains(&op)
        .then(|| json!([trial["goal"], op, trial["at"], trial["arm"], trial["pick"]]))
}

#[derive(Default)]
struct Counts([usize; 7]);
impl Counts {
    fn winner(&self) -> usize {
        (0..7)
            .max_by_key(|&i| (self.0[i], std::cmp::Reverse(i)))
            .unwrap_or_default()
    }
}
#[derive(Default)]
struct Track {
    counts: Counts,
    last: Option<usize>,
    days: BTreeMap<i64, usize>,
    scored: usize,
    hits: usize,
    common: usize,
    repeat: usize,
    recent: u16,
    issued: usize,
    observed: usize,
    shown: usize,
    held: usize,
    held_previewed: usize,
    matches: [usize; 2],
    resolved: [usize; 2],
    timely: [usize; 2],
    last_hint: i64,
    last_miss: i64,
}
impl Track {
    fn learn(&mut self, op: usize, base: usize, at: i64) {
        if let Some(last) = self.last {
            self.scored += 1;
            let hit = self.counts.winner() == op;
            self.hits += usize::from(hit);
            self.recent = (self.recent << 1) | u16::from(hit);
            self.common += usize::from(base == op);
            self.repeat += usize::from(last == op);
        }
        *self.days.entry(at / DAY).or_default() += 1;
        self.counts.0[op] += 1;
        self.last = Some(op);
    }
    fn gate(&self, now: i64) -> &'static str {
        if self.scored < MIN || self.days.len() < DAYS {
            return "learning";
        }
        if self.observed * 2 < self.issued.saturating_sub(self.shown) {
            return "coverage";
        }
        if self.recent.count_ones() < 13
            || self.counts.0[self.counts.winner()] * 5 < (self.scored + 1) * 4
            || self.hits * 5 < self.scored * 4
            || self.last_miss > 0 && now - self.last_miss < DAY
        {
            return "cooling";
        }
        if self.hits < self.common.max(self.repeat) + 3
            || self.hits * 100 < self.common.max(self.repeat) * 100 + self.scored * 5
        {
            return "baseline";
        }
        match self.counts.winner() {
            0..=4 => "qualified",
            _ => "unsupported",
        }
    }
}
#[derive(Default)]
pub(crate) struct History {
    tracks: BTreeMap<String, Track>,
}
impl History {
    pub(crate) fn load(db: &Connection, project: &[u8], host: &str, now: i64) -> Result<Self> {
        // Bound the indexed scan even for a very busy checkout. No transcript replay.
        let mut q = db.prepare(
            r#"SELECT seen,exposed,json_extract(scores,'$.assist') FROM episodes
             WHERE project=? AND host=? AND seen BETWEEN ? AND ? AND instr(scores,'"assist":')>0
             ORDER BY seen DESC,rowid DESC LIMIT 512"#,
        )?;
        let rows = q
            .query_map(params![project, host, now - 7 * DAY, now], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, bool>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut result = Self::default();
        let mut base = Counts::default();
        let mut last_outcome = 0;
        for (seen, exposed, raw) in rows.into_iter().rev() {
            let x: V = serde_json::from_str(&raw)?;
            let goal = s(&x[0]);
            if !GOALS.contains(&goal) {
                continue;
            }
            let track = result.tracks.entry(goal.to_owned()).or_default();
            let shown = x[3] == "shown";
            if x[1].is_null() {
                track.issued += 1;
                if shown || x[3] == "hold" {
                    track.last_hint = seen;
                }
                if shown {
                    track.shown += 1;
                }
                if x[3] == "hold" {
                    track.held += 1;
                }
                continue;
            }
            let Some(op) = LABELS.iter().position(|label| x[1] == *label) else {
                continue;
            };
            // Assignment survives a preview, but the outcome is no longer a control.
            if exposed && x[3] == "hold" {
                track.held_previewed += 1;
                continue;
            }
            if shown || x[3] == "hold" {
                let arm = usize::from(shown);
                track.resolved[arm] += 1;
                if x[2]
                    .as_i64()
                    .is_some_and(|t| (5..=60).contains(&seen.saturating_sub(t)))
                {
                    track.timely[arm] += 1;
                }
                track.matches[arm] += usize::from(x[4] == x[1]);
                if shown && x[4] != x[1] {
                    track.last_miss = seen;
                }
            }
            if !exposed && !shown && seen > n(&x[2]) {
                track.observed += 1;
            }
            // An overlapping episode must not borrow a result unknown when it began.
            if exposed
                || shown
                || n(&x[2]) >= seen
                || seen >= now
                || n(&x[2]) <= last_outcome
                || track.days.get(&(seen / DAY)).copied().unwrap_or_default() >= 16
            {
                continue;
            }
            last_outcome = seen;
            track.learn(op, base.winner(), seen);
            base.0[op] += 1;
        }
        Ok(result)
    }
    pub(crate) fn report(&self, now: i64) -> V {
        let mut result = json!({});
        for (goal, g) in &self.tracks {
            result[goal] = json!({
                "state":g.gate(now),"active_days":g.days.len(),"scored":g.scored,"required":MIN,"required_days":DAYS,
                "hits":g.hits,"common_hits":g.common,"repeat_hits":g.repeat,
                "requests":g.issued,"observed":g.observed,"shown":g.shown,"held":g.held,
                "held_previewed":g.held_previewed,
                "shown_5_to_60s":g.timely[1],"held_5_to_60s":g.timely[0],
                "shown_matches":g.matches[1],"shown_resolved":g.resolved[1],
                "held_matches":g.matches[0],"held_resolved":g.resolved[0]
            });
        }
        result
    }
}
impl Frame<'_> {
    pub(super) fn trial(&self, e: &V) -> Result<(V, Option<String>)> {
        let goal = s(&e["intent"]);
        if e["channel"] != true
            || !GOALS.contains(&goal)
            || e["action"] != goal
            || !arr(&e["omit"]).is_empty()
        {
            return Ok((V::Null, None));
        }
        let mut trial = json!({"at":self.t,"goal":goal,"arm":"blind"});
        if enabled(self.db)? {
            let history = History::load(self.db, self.project, self.host, self.t)?;
            if let Some(g) = history.tracks.get(goal)
                && g.gate(self.t) == "qualified"
                && self.t - g.last_hint >= 1800
            {
                let op = LABELS[g.counts.winner()];
                if matches!(op, "go" | "python" | "node") && !has(&e["needs"], "check") {
                    return Ok((trial, None));
                }
                trial["pick"] = json!(op);
                if self
                    .db
                    .query_row("SELECT random()%5=0", [], |r| r.get::<_, bool>(0))?
                {
                    trial["arm"] = json!("hold");
                } else {
                    trial["arm"] = json!("shown");
                    let label = match op {
                        "search" => "code search",
                        "inspect" => "file inspection",
                        "go" => "a Go check",
                        "python" => "a Python check",
                        "node" => "a Node check",
                        _ => return Ok((V::Null, None)),
                    };
                    return Ok((
                        trial,
                        Some(format!(
                            "Umbra history (advisory only). In {}/{} similar requests here, the first observed step was {label}. Follow the current request and permissions.",
                            g.counts.0[g.counts.winner()],
                            g.scored + 1
                        )),
                    ));
                }
            }
        }
        Ok((trial, None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const NOW: i64 = 100 * DAY;
    use crate::predict::reports::isolated_store as database;
    fn sample(db: &Connection, at: i64, goal: &str, op: &str, arm: &str) -> Result<()> {
        for (t, action) in [(at, V::Null), (at + 1, json!(op))] {
            let v = json!({"assist":[goal,action,at,arm,"search"]});
            db.execute(
                "INSERT INTO episodes VALUES(?, 'codex', ?, 'inspect','',?,?,?)",
                params![&[1u8][..], goal, t, v.to_string(), arm == "shown"],
            )?;
        }
        Ok(())
    }
    fn seed(db: &Connection) -> Result<()> {
        for i in 0..36 {
            let at = NOW - (36 - i) * 7200;
            sample(db, at, "review", "inspect", "blind")?;
            sample(db, at + 5, "debug", "inspect", "blind")?;
            sample(
                db,
                at + 10,
                "locate",
                if i % 9 == 4 { "inspect" } else { "search" },
                "blind",
            )?;
        }
        Ok(())
    }
    fn report(db: &Connection) -> Result<V> {
        Ok(History::load(db, &[1], "codex", NOW)?.report(NOW))
    }
    #[test]
    fn qualifications_are_local_blind_and_reversible() -> Result<()> {
        let db = database()?;
        assert!(!enabled(&db)?);
        seed(&db)?;
        let r = report(&db)?;
        assert_eq!(r["locate"]["state"], "qualified");
        assert_eq!(r["review"]["state"], "baseline");
        assert_eq!(r["locate"]["scored"], 35);
        for (project, host, at) in [
            (2, "codex", NOW),
            (1, "antigravity", NOW),
            (1, "codex", NOW + 8 * DAY),
        ] {
            assert!(History::load(&db, &[project], host, at)?.tracks.is_empty());
        }
        sample(&db, NOW - 100, "locate", "inspect", "shown")?;
        let after = report(&db)?;
        assert_eq!(after["locate"]["state"], "cooling");
        assert_eq!(after["locate"]["scored"], 35);
        assert_eq!(after["locate"]["shown_resolved"], 1);
        assert_eq!(after["locate"]["shown_matches"], 0);
        Ok(())
    }
    #[test]
    fn one_burst_weak_coverage_and_recent_drift_stay_silent() -> Result<()> {
        let db = database()?;
        for i in 1..80 {
            sample(&db, NOW - i * 4, "locate", "search", "blind")?;
        }
        assert_eq!(report(&db)?["locate"]["state"], "learning");
        db.execute("DELETE FROM episodes", [])?;
        seed(&db)?;
        for i in 1..6 {
            sample(&db, NOW - i * 4, "locate", "inspect", "hold")?;
        }
        let r = report(&db)?;
        assert_eq!(r["locate"]["state"], "cooling");
        assert_eq!(r["locate"]["held_resolved"], 5);
        db.execute("DELETE FROM episodes WHERE seen>?1", [NOW - 100])?;
        for i in 1..50 {
            sample(&db, NOW - i * 2, "locate", "inspect", "blind")?;
        }
        db.execute(
            "DELETE FROM episodes WHERE seen>?1 AND json_extract(scores,'$.assist[1]') IS NOT NULL",
            [NOW - 100],
        )?;
        assert_eq!(report(&db)?["locate"]["state"], "coverage");
        Ok(())
    }
    #[test]
    fn every_exclusion_blocks_selection_even_with_qualified_history() -> Result<()> {
        let db = database()?;
        seed(&db)?;
        let frame = Frame {
            db: &db,
            project: &[1],
            scope: &[2],
            host: "codex",
            t: NOW,
        };
        for mask in 0..16 {
            configure(&db, mask & 1 != 0)?;
            let event = json!({
                "channel":mask & 2 != 0, "intent":"locate", "origin":"request",
                "action":if mask & 4 != 0 {"locate"} else {"edit"},
                "omit":if mask & 8 != 0 {json!([])} else {json!(["search"])}
            });
            let (trial, hint) = frame.trial(&event)?;
            // Selection precedes the random holdout, so this check is deterministic.
            assert_eq!(trial["pick"] == "search", mask == 15);
            assert_eq!(hint.is_some(), trial["arm"] == "shown");
        }
        Ok(())
    }

    #[test]
    fn one_turn_one_observation_and_no_synthetic_authority() -> Result<()> {
        let db = database()?;
        seed(&db)?;
        let frame = Frame {
            db: &db,
            project: &[1],
            scope: &[2],
            host: "codex",
            t: NOW,
        };
        let mut e = json!({"channel":true,"intent":"locate","action":"locate","origin":"request","omit":[]});
        assert!(frame.trial(&e)?.1.is_none());
        configure(&db, true)?;
        let (trial, hint) = frame.trial(&e)?;
        assert_eq!(trial["pick"], "search");
        assert_eq!(hint.is_some(), trial["arm"] == "shown");
        if let Some(text) = hint {
            assert!(text.contains("32/36") && text.len() < 180);
        }
        let st = json!({"trial":trial});
        assert!(settle(&st, &e, NOW).is_none());
        let op = json!({"action":"inspect"});
        assert!(settle(&st, &op, NOW + 2).is_some());
        assert!(settle(&st, &op, NOW + 301).is_none());
        assert!(
            settle(
                &st,
                &json!({"action":"check","profile":"go","outcome":"inconclusive"}),
                NOW
            )
            .is_none()
        );
        for (k, v) in [
            ("channel", json!(false)),
            ("action", json!("correction")),
            ("omit", json!(["edit"])),
            ("intent", json!("unknown")),
        ] {
            let prev = e[k].take();
            e[k] = v;
            assert!(frame.trial(&e)?.0.is_null());
            e[k] = prev;
        }
        configure(&db, false)?;
        assert!(!enabled(&db)?);
        Ok(())
    }

    #[test]
    fn manual_preview_censors_only_withheld_outcomes() -> Result<()> {
        let db = database()?;
        let now = 10 * DAY;
        for (at, arm, exposed) in [
            (now - 60, "hold", true),
            (now - 40, "hold", false),
            (now - 20, "shown", true),
        ] {
            for (t, op, flag) in [
                (at, V::Null, arm == "shown"),
                (at + 1, json!("search"), exposed),
            ] {
                let scores = json!({"assist":["locate",op,at,arm,"search"]});
                db.execute(
                    "INSERT INTO episodes VALUES(?,'codex','locate','search','',?,?,?)",
                    params![b"demo", t, scores.to_string(), flag],
                )?;
            }
        }
        let r = History::load(&db, b"demo", "codex", now)?.report(now);
        let goal = &r["locate"];
        assert_eq!(goal["held"], 2);
        assert_eq!(goal["held_previewed"], 1);
        assert_eq!(goal["held_resolved"], 1);
        assert_eq!(goal["held_matches"], 1);
        assert_eq!(goal["shown_resolved"], 1);
        assert_eq!(goal["shown_matches"], 1);
        Ok(())
    }

    #[test]
    fn timing_separates_shown_and_held_receipts() -> Result<()> {
        let db = database()?;
        sample(&db, NOW - 100, "locate", "search", "shown")?;
        sample(&db, NOW - 60, "locate", "inspect", "hold")?;
        db.execute("UPDATE episodes SET seen=seen+5 WHERE seen=?", [NOW - 99])?;
        let r = report(&db)?;
        assert_eq!(r["locate"]["shown_5_to_60s"], 1);
        assert_eq!(r["locate"]["held_5_to_60s"], 0);
        Ok(())
    }
}
