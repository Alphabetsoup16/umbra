//! Freeze alternatives and reliability when issued, update only on a matching successor.
use super::forecast::{Scores, ranked};
use super::*;
const PRIOR: [(&str, &str); 10] = [
    ("debug", "verify"),
    ("implement", "verify"),
    ("verify", "review"),
    ("review", "implement"),
    ("locate", "explain"),
    ("compare", "review"),
    ("explain", "locate"),
    ("commit", "push"),
    ("push", "deploy"),
    ("deploy", "verify"),
];
pub(crate) fn labels(role: &str, mask: i64) -> Vec<&'static str> {
    if role == "request" {
        return PRIOR.iter().map(|x| x.0).collect();
    }
    TOOLS
        .into_iter()
        .filter(|a| {
            !(mask & 1 != 0 && *a == "edit" || mask & 2 != 0 && matches!(*a, "attempt" | "check"))
        })
        .collect()
}
fn name(key: &V) -> String {
    format!(
        "decision:{}",
        arr(key)
            .iter()
            .map(|v| v
                .as_str()
                .map(str::to_owned)
                .unwrap_or_else(|| v.to_string()))
            .collect::<Vec<_>>()
            .join("/")
    )
}
fn score(values: &Scores, k: &str) -> f64 {
    values.get(k).copied().unwrap_or_default()
}
fn round(value: f64, places: usize) -> Result<f64> {
    Ok(format!("{value:.places$}").parse()?)
}
impl Frame<'_> {
    pub(super) fn issue(
        &self,
        role: &str,
        goal: &str,
        previous: &str,
        omit: &V,
        feedback: &str,
        check_needed: bool,
    ) -> Result<V> {
        let key = json!([
            role,
            goal,
            previous,
            i64::from(has(omit, "edit")) + 2 * i64::from(has(omit, "check")),
            feedback,
            i64::from(check_needed)
        ]);
        let counts = self.counts("decision", &name(&key))?;
        let labels = labels(role, n(&key[3]));
        let support: f64 = labels.iter().map(|k| score(&counts, k)).sum();
        let mut probs = json!({});
        let mut raw = 0_f64;
        for k in &labels {
            let p = (score(&counts, k) + 1. / labels.len() as f64) / (support + 1.);
            raw = raw.max(p);
            probs[k] = json!(p);
        }
        let bucket = format!("confidence:{role}:{}", ((raw * 5.) as i64).min(4));
        let past = self.counts("decision", &bucket)?;
        let confidence = (8. * raw + score(&past, "hit")) / (8. + past.values().sum::<f64>());
        Ok(
            json!({"at":self.t,"key":key,"probs":probs,"support":support,"bucket":bucket,"confidence":confidence}),
        )
    }
    pub(super) fn resolve(&self, p: &V, actual: &str) -> Result<V> {
        let key = &p["key"];
        let probs = &p["probs"];
        if !age(
            self.t,
            &p["at"],
            if key[0] == "request" { 1800 } else { 300 },
        ) {
            return Ok(V::Null);
        }
        if probs[actual].is_null() {
            return Ok(json!({"role":key[0],"outside":true}));
        }
        let labels = labels(s(&key[0]), n(&key[3]));
        let mut top = "";
        let mut raw = 0.;
        let mut entropy = 0.;
        let mut brier = 0.;
        for k in &labels {
            let v = probs[k].as_f64().ok_or("probabilities")?;
            if v > raw {
                raw = v;
                top = *k;
            }
            entropy -= v * v.log2();
            brier += (v - f64::from(*k == actual)).powi(2);
        }
        entropy /= (labels.len() as f64).log2();
        let confidence = p["confidence"].as_f64().ok_or("confidence")?;
        let reason = if p["support"].as_f64().ok_or("support")? < 5. {
            "sparse"
        } else if raw < 0.55 || entropy > 0.75 {
            "uncertain"
        } else if confidence < 0.55 {
            "unreliable"
        } else {
            "ranked"
        };
        let context = name(key);
        let bucket = s(&p["bucket"]);
        self.db.execute("UPDATE patterns SET weight=weight*.97 WHERE project=? AND host=? AND goal='decision' AND context IN (?,?)",params![self.project,self.host,context,bucket])?;
        self.learn("decision", &context, actual)?;
        self.learn(
            "decision",
            bucket,
            if top == actual { "hit" } else { "miss" },
        )?;
        Ok(json!({
            "key": key,
            "actual": actual,
            "top": top,
            "raw": round(raw,5)?,
            "confidence": round(confidence,5)?,
            "reason": reason,
            "seconds": self.t-n(&p["at"]),
            "brier": round(brier,6)?
        }))
    }
    pub(super) fn follow(&self, st: &V) -> Result<V> {
        let goal = s(&st["request"]);
        if goal.is_empty() {
            return Ok(V::Null);
        }
        let mut peers = BTreeSet::new();
        let profile = s(&st["profile"]);
        let keys = words(&st["targets"]);
        if !keys.is_empty() || !profile.is_empty() {
            let mut q=self.db.prepare("SELECT body FROM streams WHERE scope=? AND host<>? AND seen BETWEEN ? AND ? ORDER BY seen DESC,rowid DESC LIMIT 12")?;
            for row in q.query_map(params![self.scope, self.host, self.t - 300, self.t], |r| {
                r.get::<_, String>(0)
            })? {
                let peer: V = serde_json::from_str(&row?)?;
                if peer["closed"] == true || peer["exposed"] == true || peer["assigned"] != true {
                    continue;
                }
                if keys.iter().any(|k| has(&peer["targets"], k)) {
                    peers.insert("shared_target");
                    if peer["picks"]["next"] == "edit" {
                        peers.insert("possible_edit");
                    }
                    if peer["edited"] == true && matches!(s(&st["goal"]), "verify" | "review") {
                        peers.insert("possible_handoff");
                    }
                }
                if !profile.is_empty()
                    && peer["profile"] == profile
                    && peer["picks"]["next"] == "check"
                    && has(&st["gaps"], "check")
                {
                    peers.insert("possible_duplicate_check");
                }
            }
        }
        let outcome = s(&st["observed_check"]);
        let edited = st["edited"] == true;
        let context = format!(
            "follow:{}",
            fallback(outcome, if edited { "edited" } else { "open" })
        );
        let baseline = match outcome {
            "failed" => "debug",
            "inconclusive" => "locate",
            "passed" => "review",
            _ if edited => "verify",
            _ => PRIOR.iter().find(|x| x.0 == goal).ok_or("request")?.1,
        };
        let mut votes = self.counts(goal, &context)?;
        *votes.entry(baseline.to_owned()).or_default() += 1.;
        let order = ranked(votes, &V::Null);
        let pick =
            (order[0].1 - order.get(1).map_or(0., |x| x.1) >= 0.5).then_some(order[0].0.as_str());
        let gate = match pick {
            None => "uncertain",
            Some("commit" | "push" | "deploy") => "approval_required",
            Some("verify") if has(&st["omit"], "check") => "excluded",
            Some("implement" | "debug") if has(&st["omit"], "edit") => "excluded",
            _ if !peers.is_empty() => "coordinate",
            Some(p)
                if outcome == "inconclusive"
                    || outcome == "failed" && !matches!(p, "debug" | "explain" | "locate") =>
            {
                "unresolved_check"
            }
            _ => "candidate",
        };
        Ok(
            json!({"at":self.t,"goal":goal,"context":context,"baseline":baseline,"pick":pick,"gate":gate,"peers":peers}),
        )
    }
    pub(super) fn resolve_follow(&self, p: &V, label: &V, correction: bool) -> Result<V> {
        if !age(self.t, &p["at"], 1800) {
            return Ok(V::Null);
        }
        if !label.is_null() && !correction {
            self.learn(s(&p["goal"]), s(&p["context"]), s(label))?;
        }
        Ok(json!({
            "actual": label,
            "redirect": correction,
            "delay": self.t-n(&p["at"]),
            "pick": p["pick"],
            "gate": p["gate"],
            "baseline": p["baseline"],
            "peers": p["peers"]
        }))
    }
}
