//! Conditional failure risk given a runner profile, not a forecast that a check will run.
use super::*;

#[derive(Default)]
pub(super) struct Trail {
    last: [Option<Receipt>; 3],
}
#[derive(Clone, Copy)]
struct Receipt {
    failed: bool,
    at: i64,
    edited: bool,
}
#[derive(Default)]
struct Count {
    failures: usize,
    total: usize,
}
impl Count {
    fn add(&mut self, failed: bool) {
        self.total += 1;
        self.failures += usize::from(failed);
    }
    fn risk(&self, prior: f64, strength: f64) -> f64 {
        (self.failures as f64 + strength * prior) / (self.total as f64 + strength)
    }
}
#[derive(Default)]
struct Score {
    loss: f64,
    correct: usize,
    detected: usize,
    alarms: usize,
}
impl Score {
    fn grade(&mut self, p: f64, failed: bool) {
        self.loss += (p - f64::from(failed)).powi(2);
        self.correct += usize::from((p > 0.5) == failed);
        self.detected += usize::from(p > 0.5 && failed);
        self.alarms += usize::from(p > 0.5 && !failed);
    }
    fn report(&self, n: usize) -> V {
        json!({"correct":self.correct,"detected":self.detected,"false_alarms":self.alarms,
        "brier":(n>0).then(||self.loss/n as f64)})
    }
}
#[derive(Default)]
struct Transition {
    all: Count,
    action: [Count; TOOLS.len()],
    edit: [Count; 2],
}
#[derive(Default)]
struct Profile {
    transitions: [Transition; 2],
    held: Count,
    scores: [Score; 4],
    rechecks: [Count; 2],
    unsupported: usize,
}
#[derive(Default)]
pub(super) struct Audit([Profile; 3]);
const PROFILES: [&str; 3] = ["go", "node", "python"];
impl Audit {
    pub(super) fn observe(
        &mut self,
        trail: &mut Trail,
        e: &V,
        action: Option<usize>,
        train: bool,
        held: bool,
    ) -> Option<(bool, bool)> {
        if e["action"] == "edit" && e["tracked"] == true && e["origin"] == "tool" {
            for last in trail.last.iter_mut().flatten() {
                last.edited = true;
            }
        }
        if e["action"] != "check" {
            return None;
        }
        let Some(i) = PROFILES.iter().position(|p| e["profile"] == *p) else {
            trail.last.fill(None);
            return None;
        };
        let at = n(&e["at"]);
        let previous = trail.last[i]
            .take()
            .filter(|r| (0..=LEARN_SECONDS).contains(&at.saturating_sub(r.at)));
        if e["origin"] != "runner" || !matches!(s(&e["outcome"]), "passed" | "failed") {
            return None;
        }
        let failed = e["outcome"] == "failed";
        trail.last[i] = Some(Receipt {
            failed,
            at,
            edited: false,
        });
        let result = Some((previous.is_some_and(|r| r.failed), failed));
        let profile = &mut self.0[i];
        let (Some(last), Some(a)) = (previous, action) else {
            if held {
                profile.unsupported += 1
            }
            return result;
        };
        let edited = usize::from(last.edited);
        let t = &mut profile.transitions[usize::from(last.failed)];
        if train {
            t.all.add(failed);
            t.action[a].add(failed);
            t.edit[edited].add(failed);
        } else if held {
            if t.all.total == 0 {
                profile.unsupported += 1;
                return result;
            }
            let rate = t.all.risk(0.5, 2.);
            // Shrink sparse action cells toward the previous-result transition.
            let risks = [
                f64::from(last.failed),
                rate,
                t.action[a].risk(rate, 4.),
                t.edit[edited].risk(rate, 4.),
            ];
            if last.failed {
                profile.rechecks[edited].add(failed);
            }
            for (score, p) in profile.scores.iter_mut().zip(risks) {
                score.grade(p, failed);
            }
            profile.held.add(failed);
        }
        result
    }
    pub(super) fn report(&self) -> V {
        let mut result = json!({});
        for (name, p) in PROFILES.into_iter().zip(&self.0) {
            let n = p.held.total;
            result[name] = json!({"evaluated":n,"unmatched":p.unsupported,"failures":p.held.failures,
                "last":p.scores[0].report(n),"transition":p.scores[1].report(n),"action":p.scores[2].report(n),"edit_context":p.scores[3].report(n),
                "rechecks_after_failure":{"after_tracked_edit":{"evaluated":p.rechecks[1].total,"failed":p.rechecks[1].failures},
                "without_tracked_edit":{"evaluated":p.rechecks[0].total,"failed":p.rechecks[0].failures}}});
        }
        result
    }
}
