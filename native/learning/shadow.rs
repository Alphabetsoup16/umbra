//! Silent preparation, check risk, and post-failure reads.
use super::forecast::Scores;
use super::*;
pub(super) fn span(data: &[u8], line: usize) -> Option<V> {
    let start = std::time::Instant::now();
    if !(1..=4096).contains(&line) {
        return None;
    }
    let mut offset = 0;
    for _ in 1..line {
        offset += data[offset..data.len().min(65536)]
            .iter()
            .position(|x| *x == 10)?
            + 1;
    }
    let limit = (offset + 4096).min(data.len());
    let mut end = offset;
    let mut count = 0;
    while count < 32 && end < limit {
        if let Some(nl) = data[end..limit].iter().position(|x| *x == 10) {
            end += nl + 1;
        } else if limit < data.len() {
            break;
        } else {
            end = limit;
        }
        count += 1;
    }
    (count != 0).then(
        || json!({"line":line,"lines":count,"size":end-offset,"us":start.elapsed().as_micros()}),
    )
}
fn score(values: &Scores, k: &str) -> f64 {
    values.get(k).copied().unwrap_or_default()
}
fn rate(v: &Scores) -> Result<Option<f64>> {
    let failed = score(v, "failed");
    let total = failed + score(v, "passed");
    if total < 5. {
        return Ok(None);
    }
    Ok(Some(
        format!("{:.4}", (failed + 1.) / (total + 2.)).parse()?,
    ))
}
fn pending(prior: &V, t: i64) -> Option<V> {
    if !age(t, &prior["at"], 300) || n(&prior["steps"]) >= 8 {
        return None;
    }
    let mut item = prior.clone();
    item["steps"] = json!(n(&prior["steps"]) + 1);
    Some(item)
}
impl Frame<'_> {
    pub(super) fn advance(&self, prior: &V, e: &V, goal: &str, eligible: bool) -> Result<(V, V)> {
        let t = self.t;
        let action = s(&e["action"]);
        let profile = s(&e["profile"]);
        let outcome = s(&e["outcome"]);
        let target = &e["target"];
        let valid = matches!(profile, "node" | "python" | "go");
        let mut next = json!({});
        let mut record = json!({});
        let context = format!("risk:{profile}");
        if let Some(w) = pending(&prior["window"], t) {
            if action == "edit" {
                record["match"] = json!({"steps":w["steps"],"hit":has(&e["edits"],s(&w["key"])),"delay":t-n(&w["at"])});
            } else {
                next["window"] = w;
            }
        }
        if let Some(r) = pending(&prior["risk"], t) {
            if action == "check" {
                if r["profile"] == profile && matches!(outcome, "passed" | "failed") {
                    let failed = f64::from(outcome == "failed");
                    let mut values = vec![("failed", failed), ("passed", 1. - failed)];
                    for key in ["*", s(&r["goal"])] {
                        if key != "*"
                            && let (Some(a), Some(b)) = (r["base"].as_f64(), r["specific"].as_f64())
                        {
                            values.extend([
                                ("paired", 1.),
                                ("gain", (a - failed).powi(2) - (b - failed).powi(2)),
                            ]);
                        }
                        let old = self.counts(key, &context)?;
                        for (label, value) in &values {
                            self.write(key, &context, label, score(&old, label) * 0.95 + value)?;
                        }
                    }
                    record["check"] = json!({
                        "steps": r["steps"],
                        "failed": failed as i64,
                        "delay": t-n(&r["at"]),
                        "warn": r["warn"],
                        "selected": r["selected"],
                        "base": r["base"],
                        "specific": r["specific"]
                    });
                }
            } else if action != "edit" {
                next["risk"] = r;
            }
        }
        if eligible && valid {
            let base = rate(&self.counts("*", &context)?)?;
            let old = self.counts(goal, &context)?;
            let specific = rate(&old)?;
            let paired = score(&old, "paired");
            let choose = specific.is_some()
                && base.is_some()
                && paired >= 7.5
                && score(&old, "gain") > 0.02 * paired;
            let warn = if choose { specific } else { base }.is_some_and(|p| p >= 0.6);
            next["risk"] = json!({
                "at": t,
                "profile": profile,
                "goal": goal,
                "base": base,
                "specific": specific,
                "selected": if choose{"specific"}else{"base"},
                "warn": warn,
                "steps": 0
            });
            record["issued"] = json!(warn);
        }
        if !e["window"].is_null() {
            next["window"] = e["window"].clone();
            next["window"]["at"] = json!(t);
            next["window"]["steps"] = json!(0);
            record["prepared"] = json!([e["window"]["size"], e["window"]["us"]]);
        }
        if let Some(probe) = pending(&prior["probe"], t) {
            if action == "search" {
                next["probe"] = probe;
            } else if action == "inspect" && !target.is_null() {
                let hits = i64::from(probe["keys"][0] == *target)
                    + 2 * i64::from(probe["keys"][1] == *target);
                record["read"] = json!([probe["steps"], t - n(&probe["at"]), hits]);
            }
        }
        if action == "check" && valid && outcome == "failed" {
            let key = &next["window"]["key"];
            let mask = i64::from(!target.is_null()) + 2 * i64::from(!key.is_null());
            record["options"] = json!(mask);
            if mask == 3 && key == target {
                record["same_file"] = json!(true);
            }
            if !key.is_null() {
                record["bytes"] = next["window"]["size"].clone();
            }
            if mask != 0 {
                next["probe"] = json!({"at":t,"steps":0,"keys":[target,key]});
            }
        }
        Ok((next, record))
    }
}
