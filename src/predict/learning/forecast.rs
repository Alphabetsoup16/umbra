use super::*;
pub(super) fn contexts(seq: &V) -> Vec<String> {
    let a = words(seq);
    (1..=a.len().min(3))
        .map(|l| a[a.len() - l..].join("/"))
        .collect()
}
fn prior(action: &str) -> &'static [&'static str] {
    match action {
        "debug" | "implement" => &["locate", "edit"],
        "compare" => &["locate", "review"],
        "verify" => &["check", "review"],
        "review" => &["locate", "check"],
        "locate" => &["search", "inspect"],
        "search" => &["inspect", "search"],
        "inspect" => &["search", "edit"],
        "attempt" => &["inspect", "review"],
        "edit" => &["check", "review"],
        "passed" => &["review"],
        "failed" => &["debug", "locate"],
        "inconclusive" => &["debug"],
        _ => &[],
    }
}
pub(super) fn settle(pending: &V, action: &str, edits: &V, t: i64) -> Result<(V, Vec<V>)> {
    let mut scores = json!({});
    let mut keep = vec![];
    for mut old in arr(pending).iter().cloned() {
        let elapsed = t.saturating_sub(n(&old["at"]));
        let steps = n(&old["steps"]) + 1;
        old["steps"] = json!(steps);
        let base = i64::from(old["base"] == action);
        let picks = old["picks"].as_object_mut().ok_or("missing picks")?;
        for (name, count, seconds) in WINDOWS {
            if let Some(pick) = picks.get_mut(name) {
                if !(0..=seconds).contains(&elapsed) {
                    picks.remove(name);
                } else if steps < count as i64 {
                    // Replace a matched label with its first lead. Like replay, grade
                    // both hits and misses only when the full window is observable.
                    if pick == action {
                        *pick = json!(elapsed);
                    }
                } else {
                    let first = pick.as_i64();
                    if scores[name].is_null() {
                        scores[name] = json!([]);
                    }
                    scores[name].as_array_mut().ok_or("score")?.push(json!([
                        i64::from(first.is_some() || pick == action),
                        base,
                        first.unwrap_or(elapsed)
                    ]));
                    picks.remove(name);
                }
            }
        }
        if !arr(edits).is_empty() && !arr(&old["refs"]).is_empty() && (0..=300).contains(&elapsed) {
            if scores["file"].is_null() {
                scores["file"] = json!([]);
            }
            let hit = words(edits).iter().any(|x| has(&old["refs"], x));
            scores["file"]
                .as_array_mut()
                .ok_or("score")?
                .push(json!([i64::from(hit), 0, elapsed]));
            old["refs"] = json!([]);
        }
        if old["picks"] != json!({}) || !arr(&old["refs"]).is_empty() && elapsed <= 300 && steps < 8
        {
            keep.push(old);
        }
    }
    Ok((scores, keep))
}
fn decay(seen: i64, t: i64) -> f64 {
    (-((t - seen) as f64) / (14 * DAY) as f64).exp2()
}
fn excluded(omit: &V, label: &str) -> bool {
    has(omit, label) || label == "attempt" && has(omit, "check")
}
pub(super) type Scores = BTreeMap<String, f64>;
pub(super) fn ranked(values: Scores, omit: &V) -> Vec<(String, f64)> {
    let mut out: Vec<_> = values
        .into_iter()
        .filter(|(k, _)| !excluded(omit, k))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}
impl Frame<'_> {
    pub(super) fn learn(&self, goal: &str, ctx: &str, action: &str) -> Result<()> {
        let previous = self
            .db
            .query_row(
                "SELECT weight,seen FROM patterns WHERE project=? AND host=? AND goal=?
             AND context=? AND action=? AND seen>=?",
                params![
                    self.project,
                    self.host,
                    goal,
                    ctx,
                    action,
                    self.t - 90 * DAY,
                ],
                |r| Ok((r.get::<_, f64>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
            .unwrap_or((0., self.t));
        // Accumulate at the newest observation. Reads still exclude future rows.
        let (weight, seen) = previous;
        let t = self.t.max(seen);
        let total = weight * decay(seen, t) + decay(self.t, t);
        Frame { t, ..*self }.write(goal, ctx, action, total.min(64.))
    }
    pub(super) fn write(&self, goal: &str, ctx: &str, action: &str, weight: f64) -> Result<()> {
        self.db
            .prepare("INSERT INTO patterns VALUES(?,?,?,?,?,?,?) ON CONFLICT DO UPDATE SET seen=excluded.seen,weight=excluded.weight WHERE excluded.seen>=patterns.seen")?
            .execute(params![
                self.project,
                self.host,
                goal,
                ctx,
                action,
                self.t,
                weight
            ])?;
        Ok(())
    }
    fn rows(&self, goal: &str, ctx: &str, all: bool) -> Result<Vec<(String, f64, bool)>> {
        let tail = if all {
            ""
        } else if ctx.starts_with("file/") {
            " ORDER BY weight DESC,seen DESC LIMIT 8"
        } else if ctx.starts_with("path:") {
            " ORDER BY seen DESC,action LIMIT 32"
        } else {
            ""
        };
        let mut q=self.db.prepare(&format!("SELECT action,weight,seen,host FROM patterns WHERE project=? AND goal=? AND context=? AND seen BETWEEN ? AND ? AND (? OR host=?){tail}"))?;
        Ok(q.query_map(
            params![
                self.project,
                goal,
                ctx,
                self.t - 90 * DAY,
                self.t,
                all,
                self.host
            ],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get::<_, f64>(1)? * decay(r.get(2)?, self.t),
                    r.get::<_, String>(3)? == self.host,
                ))
            },
        )?
        .collect::<rusqlite::Result<_>>()?)
    }
    pub(super) fn counts(&self, goal: &str, ctx: &str) -> Result<Scores> {
        Ok(self
            .rows(goal, ctx, false)?
            .into_iter()
            .map(|(k, v, _)| (k, v))
            .collect())
    }
    pub(super) fn companions(
        &self,
        goal: &str,
        old: &V,
        current: &V,
        refs: &mut Vec<V>,
        withheld: bool,
    ) -> Result<V> {
        if withheld || current.is_null() {
            return Ok(json!([]));
        }
        let source = s(&current[0]);
        if old[0] != source && age(self.t, &old[1], 300) {
            self.learn(
                goal,
                &format!("file/{}", s(&old[0])),
                &format!("{source}{}", s(&current[1])),
            )?;
        }
        for (item, w, _) in self.rows(goal, &format!("file/{source}"), false)? {
            let Some((key, digest)) = item.split_at_checked(32) else {
                continue;
            };
            if !refs.iter().any(|v| v[0] == key) && w >= 1.5 {
                refs.push(json!([key, digest]));
                break;
            }
        }
        refs.truncate(3);
        Ok(json!([source, self.t]))
    }
    pub(super) fn paths(
        &self,
        goal: &str,
        history: &V,
        action: &str,
        signal: &str,
        omit: &V,
    ) -> Result<(V, V)> {
        if arr(history).len() == 3 && age(self.t, &history[0][0], 300) {
            self.learn(
                goal,
                &format!("path:{}", s(&history[0][2])),
                &[s(&history[1][1]), s(&history[2][1]), action].join("/"),
            )?;
        }
        let recent = append(history, json!([self.t, action, signal]), 3);
        let mut paths: Vec<_> = self
            .rows(goal, &format!("path:{signal}"), false)?
            .into_iter()
            .filter(|(k, w, _)| *w >= 1.5 && !k.split('/').any(|step| excluded(omit, step)))
            .collect();
        paths.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        let branches: Vec<_> = paths
            .iter()
            .take(3)
            .map(|(k, _, _)| k.split('/').collect::<Vec<_>>())
            .collect();
        Ok((json!(recent), json!(branches)))
    }
    pub(super) fn forecast(
        &self,
        goal: &str,
        seq: &V,
        gaps: &[&str],
        prepared: bool,
        omit: &V,
    ) -> Result<(V, V)> {
        let last = arr(seq).last().map(s).ok_or("empty sequence")?;
        let mut votes = Scores::new();
        let mut reasons: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut add = |k: &str, w: f64, reason: &str| {
            *votes.entry(k.to_owned()).or_default() += w;
            reasons
                .entry(k.to_owned())
                .or_default()
                .insert(reason.to_owned());
        };
        for (i, k) in prior(last).iter().enumerate() {
            add(k, 1.4 - i as f64 * 0.5, "workflow prior");
        }
        if prepared && matches!(last, "debug" | "implement") {
            add("edit", 0.75, "tracked references");
        }
        for k in gaps {
            add(k, 1.5, "open requirement");
        }
        for (i, ctx) in contexts(seq).iter().enumerate() {
            for (label, w, own) in self.rows(goal, ctx, true)? {
                if w >= 1.5 {
                    add(
                        &label,
                        (i + 1) as f64 * w / (2. + w) * if own { 1. } else { 0.25 },
                        &format!("{} suffix {}", if own { "agent" } else { "project" }, i + 1),
                    );
                }
            }
        }
        let order = ranked(votes, omit);
        let Some((top, score)) = order.first() else {
            return Ok((json!({}), json!({})));
        };
        let margin = order.get(1).map_or(f64::INFINITY, |r| score - r.1);
        if margin < 0.1 && gaps.is_empty() {
            return Ok((json!({}), json!({})));
        }
        let mut picks = json!({"next":top});
        if *score >= 2. && margin >= 0.5 {
            picks["immediate"] = json!(top);
        }
        for name in ["workflow", "session"] {
            let defaults = if gaps.is_empty() { prior(goal) } else { gaps };
            let mut options: Scores = defaults
                .iter()
                .enumerate()
                .map(|(i, k)| (k.to_string(), 1. / (i + 1) as f64))
                .collect();
            if name == "session" && gaps.contains(&"review") {
                *options.entry("review".into()).or_default() += 1.;
            }
            for (label, w, own) in self.rows(goal, &format!("{name}/{last}"), true)? {
                if w >= 1.5 {
                    *options.entry(label.clone()).or_default() +=
                        (w / 2.).min(3.) * if own { 1. } else { 0.25 };
                    reasons
                        .entry(label)
                        .or_default()
                        .insert(format!("{name} episodes"));
                }
            }
            if let Some((winner, _)) = ranked(options, omit).first() {
                picks[name] = json!(winner);
                if defaults.contains(&winner.as_str()) {
                    reasons
                        .entry(winner.clone())
                        .or_default()
                        .insert("goal prior".into());
                }
            }
        }
        let mut why = json!({});
        for pick in picks.as_object().ok_or("picks")?.values() {
            let label = s(pick);
            why[label] = json!(reasons.get(label));
        }
        Ok((picks, why))
    }
}

#[test]
fn early_matches_need_a_complete_window_and_keep_first_lead() -> Result<()> {
    for (name, count, seconds) in WINDOWS {
        let start = json!([{"at":10,"steps":0,"base":"inspect","picks":{(name):"edit"}}]);
        for hit in [true, false] {
            let mut pending = start.clone();
            for step in 1..=count {
                let action = if hit { "edit" } else { "inspect" };
                let (score, remaining) = settle(&pending, action, &V::Null, 10 + step as i64)?;
                if step < count {
                    assert_eq!(score, json!({}), "{name} step {step}");
                } else {
                    assert_eq!(
                        score[name],
                        json!([[i64::from(hit), i64::from(!hit), if hit { 1 } else { step }]])
                    );
                    assert!(remaining.is_empty());
                }
                pending = V::Array(remaining);
                if step < count {
                    let (expired, left) = settle(&pending, action, &V::Null, 11 + seconds)?;
                    assert_eq!(expired, json!({}));
                    assert!(left.is_empty());
                }
            }
        }
    }
    Ok(())
}
