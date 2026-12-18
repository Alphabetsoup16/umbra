//! Matched, prequential evidence tests. All state dies with the host replay.
use super::{ACTIONS, Action, Dist, Map, N, Prediction, Score, V, json, s};
use crate::predict::focus;

const GOALS: [&str; 6] = [
    "debug",
    "verify",
    "implement",
    "review",
    "locate",
    "compare",
];
const WINDOW: usize = 8;

#[derive(Clone, Copy, Default)]
pub(super) struct Trail {
    goal: Option<usize>,
    actions: [Option<Action>; WINDOW],
}

impl Trail {
    fn advance(&mut self, goal: Option<usize>, action: Action) {
        if self.goal != goal {
            self.actions.fill(None);
        }
        self.goal = goal;
        self.actions.rotate_right(1);
        self.actions[0] = Some(action);
    }
    fn previous(&self, current: Action) -> (Option<Action>, Option<Action>) {
        let Some(goal) = self.goal else {
            return (None, None);
        };
        if ACTIONS[current.0] == "check" {
            return (None, None);
        }
        let mut earlier = self.actions[1..]
            .iter()
            .flatten()
            .copied()
            .filter(|a| ACTIONS[a.0] != "check");
        let recent = earlier.clone().find(|a| a.0 != current.0);
        let selected = focus(GOALS[goal])
            .and_then(|label| earlier.find(|a| a.0 != current.0 && ACTIONS[a.0] == label));
        (recent, selected)
    }
}

// Each ablation has its own counts, trained only on the original observation.
#[derive(Clone, Copy, Hash, Eq, PartialEq)]
enum Key {
    Goal(usize),
    Local(usize),
    Joint(usize, usize),
    Profile(Option<usize>, usize),
    Check(Option<usize>, usize, bool),
    History(bool, usize, usize, usize),
}

#[derive(Default)]
struct Comparison {
    cases: usize,
    base: Score,
    candidate: Score,
    gains: usize,
    losses: usize,
}
impl Comparison {
    fn grade(&mut self, base: Dist, candidate: Dist, actual: Action) {
        self.cases += 1;
        let before = self.base.grade(base, actual);
        let after = self.candidate.grade(candidate, actual);
        self.gains += usize::from(!before && after);
        self.losses += usize::from(before && !after);
    }
    fn report(&self) -> V {
        json!({"cases":self.cases,"base":self.base.report(self.cases),
            "candidate":self.candidate.report(self.cases),"gains":self.gains,"losses":self.losses})
    }
}

#[derive(Default)]
pub(super) struct Experiment {
    counts: Map<Key, [u32; N]>,
    goal_vs_joint: Comparison,
    local_vs_joint: Comparison,
    check: Comparison,
    swaps: usize,
    flips: usize,
    movement: f64,
    recent_vs_compact: Comparison,
    joint_vs_compact: Comparison,
    changed: Comparison,
    repeats: Comparison,
    switches: Comparison,
}

struct Check {
    profile: usize,
    passed: bool,
    base: Dist,
    conditioned: Dist,
    swap: Option<Dist>,
}

pub(super) struct Frozen {
    pub trail: Trail,
    goal: Dist,
    local: Dist,
    joint: Dist,
    recent: Dist,
    compact: Dist,
    check: Option<Check>,
}

impl Experiment {
    fn predict(&self, key: Key, prior: Dist) -> Dist {
        let Some(counts) = self.counts.get(&key) else {
            return prior;
        };
        let total = counts.iter().sum::<u32>() as f64 + 4.;
        std::array::from_fn(|i| (counts[i] as f64 + 4. * prior[i]) / total)
    }
    pub fn issue(&self, mut trail: Trail, e: &V, p: &Prediction) -> Frozen {
        let g = GOALS.iter().position(|v| *v == s(&e["goal"]));
        let a = p.repeat.0;
        trail.advance(g, p.repeat);
        let goal = g.map_or(p.frequency, |g| self.predict(Key::Goal(g), p.frequency));
        let local = self.predict(Key::Local(a), p.frequency);
        let joint = g.map_or(local, |g| {
            self.predict(
                Key::Joint(g, a),
                std::array::from_fn(|i| (goal[i] + local[i]) * 0.5),
            )
        });
        let profile = ["go", "node", "python"]
            .iter()
            .position(|v| *v == s(&e["profile"]));
        let check = match (s(&e["origin"]), ACTIONS[a], s(&e["outcome"]), profile) {
            ("runner", "check", outcome @ ("passed" | "failed"), Some(profile)) => {
                let base = self.predict(Key::Profile(g, profile), joint);
                let passed = outcome == "passed";
                let key = Key::Check(g, profile, passed);
                let other = Key::Check(g, profile, !passed);
                let swap = (self.counts.contains_key(&key) && self.counts.contains_key(&other))
                    .then(|| self.predict(other, base));
                Some(Check {
                    profile,
                    passed,
                    base,
                    conditioned: self.predict(key, base),
                    swap,
                })
            }
            _ => None,
        };
        let (r, c) = trail.previous(p.repeat);
        let with_history = |compact, prior: Option<Action>| match (g, prior) {
            (Some(g), Some(b)) => self.predict(Key::History(compact, g, a, b.0), joint),
            _ => joint,
        };
        Frozen {
            trail,
            goal,
            local,
            joint,
            check,
            recent: with_history(false, r),
            compact: with_history(true, c),
        }
    }
    pub fn resolve(&mut self, f: Frozen, p: &Prediction, actual: Action) -> Dist {
        let g = f.trail.goal;
        let a = p.repeat.0;
        let mut train = |key| self.counts.entry(key).or_default()[actual.0] += 1;
        train(Key::Local(a));
        if let Some(goal) = g {
            self.goal_vs_joint.grade(f.goal, f.joint, actual);
            self.local_vs_joint.grade(f.local, f.joint, actual);
            train(Key::Goal(goal));
            train(Key::Joint(goal, a));
            let (recent, compact) = f.trail.previous(p.repeat);
            if let Some(r) = recent {
                self.joint_vs_compact.grade(f.joint, f.compact, actual);
                self.recent_vs_compact.grade(f.recent, f.compact, actual);
                train(Key::History(false, goal, a, r.0));
                if let Some(c) = compact {
                    train(Key::History(true, goal, a, c.0));
                }
                if compact.map(|x| x.0) != Some(r.0) {
                    self.changed.grade(f.recent, f.compact, actual);
                }
            }
        }
        let mut full = f.compact;
        if let Some(Check {
            profile,
            passed,
            base,
            conditioned,
            swap,
        }) = f.check
        {
            self.check.grade(base, conditioned, actual);
            train(Key::Profile(g, profile));
            full = conditioned;
            if let Some(other) = swap {
                self.swaps += 1;
                self.flips += usize::from(super::winner(conditioned) != super::winner(other));
                self.movement += conditioned
                    .iter()
                    .zip(other)
                    .map(|(x, y)| (x - y).abs())
                    .sum::<f64>()
                    * 0.5;
            }
            train(Key::Check(g, profile, passed));
        }
        let bucket = if actual.0 == a {
            &mut self.repeats
        } else {
            &mut self.switches
        };
        bucket.grade(p.frequency, full, actual);
        full
    }
    pub fn report(&self) -> V {
        let unknown = self.repeats.cases + self.switches.cases - self.goal_vs_joint.cases;
        json!({"missing_goal":unknown,"version":1,"automatic_promotion":false,
            "goal_vs_joint":self.goal_vs_joint.report(),"local_vs_joint":self.local_vs_joint.report(),
            "profile_vs_check":self.check.report(),
            "check_swap":{"supported":self.swaps,"top_changes":self.flips,
                "mean_total_variation":(self.swaps>0).then(||self.movement/self.swaps as f64)},
            "joint_vs_compact":self.joint_vs_compact.report(),
            "recent_vs_compact":self.recent_vs_compact.report(),
            "different_selection":self.changed.report(),
            "frequency_vs_full":{"repeat":self.repeats.report(),"switch":self.switches.report()}
        })
    }
}
