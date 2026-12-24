//! Numeric, replaceable project model. Only the caller can create a trial.
//! Freeze each expert's vote before seeing the next operation. Receipt order
//! controls updates, so delayed labels never rewrite previously issued scores.
use super::*;
mod extension;
mod models;
mod outcomes;
mod prior;
mod recurrent;
mod reliability;
pub(super) use reliability::EvidencePolicy;
pub(crate) mod sequence;
mod storage;
mod weights;
// A late label can update the learners, but never a forecast score.
const LEARN_SECONDS: i64 = 300;
use models::{Distribution, Learner, Linear, Network, top};
const N: usize = TOOLS.len();
const WIDTH: usize = 31;
const MEMORY: usize = 32;
const EXPERTS: usize = 6;
pub(crate) const NAMES: [&str; EXPERTS] = ["raw", "repeat", "common", "memory", "linear", "neural"];
const VERSION: i64 = 1;

#[test]
fn checkpoint_v1_feature_contract() {
    assert_eq!(VERSION, 1);
    assert_eq!(TOOLS, ["search", "inspect", "edit", "attempt", "check"]);
    assert_eq!(
        assist::GOALS,
        [
            "locate",
            "compare",
            "debug",
            "review",
            "implement",
            "verify"
        ]
    );
    for (i, host) in ["codex", "antigravity", "hermes", "claude", "other"]
        .iter()
        .enumerate()
    {
        assert_eq!(
            Features::from_ops(&[json!("edit"), json!("check")], host, "verify", "failed")
                .unwrap()
                .0,
            [0, 5, 8, 12, 16 + i, 26, 30]
        );
    }
}
#[derive(Clone, Copy)]
struct Features([usize; 7]);
impl Features {
    fn action(self) -> usize {
        self.0[1] - 1
    }
    fn run_index(self) -> usize {
        self.0[3] - 12
    }
    // The existing unknown-client slot is the neutral view. All other
    // features, including goal and check outcome, must survive unchanged.
    fn neutral(mut self) -> Self {
        self.0[4] = 20;
        self
    }
    fn task(self) -> Option<usize> {
        let goal = self.0[5] - 21;
        (goal < assist::GOALS.len()).then_some(goal)
    }
    fn parse(a: [usize; 7]) -> Option<Self> {
        let ranges = [0..1, 1..6, 6..12, 12..16, 16..21, 21..28, 28..WIDTH];
        a.iter()
            .zip(ranges)
            .all(|(i, r)| r.contains(i))
            .then_some(Self(a))
    }
    fn encode(recent: &V, host: &str, goal: &str, outcome: &str) -> Option<Self> {
        Self::from_ops(arr(recent), host, goal, outcome)
    }
    fn from_ops(ops: &[V], host: &str, goal: &str, outcome: &str) -> Option<Self> {
        let current = ops.last()?;
        let op = TOOLS.iter().position(|x| current == *x)?;
        let prev = ops
            .iter()
            .rev()
            .nth(1)
            .and_then(|v| TOOLS.iter().position(|a| v == *a))
            .unwrap_or(N);
        let run = ops
            .iter()
            .rev()
            .take(4)
            .take_while(|&x| x == current)
            .count();
        let client = ["codex", "antigravity", "hermes", "claude"]
            .iter()
            .position(|&h| h == host)
            .unwrap_or(4);
        let task = assist::GOALS.iter().position(|&g| g == goal).unwrap_or(6);
        let check = match outcome {
            "passed" => 1,
            "failed" => 2,
            _ => 0,
        };
        Self::parse([
            0,
            1 + op,
            6 + prev,
            11 + run,
            16 + client,
            21 + task,
            28 + check,
        ])
    }
}
#[derive(Default)]
struct Engine {
    linear: Linear,
    network: Network,
    // Short, categorical retrieval memory. Never contains paths or prompt text.
    history: Vec<(Features, usize)>,
    loss: [f32; EXPERTS],
}
fn point(i: usize) -> Distribution {
    std::array::from_fn(|j| f32::from(j == i))
}
impl Engine {
    fn retrieve(&self, x: Features) -> Distribution {
        // Back off from similar tasks on this client to activity across this project.
        let mut p = [0.1; N];
        p[x.action()] += 1.;
        for (age, (past, next)) in self.history.iter().rev().enumerate() {
            if past.action() != x.action() {
                continue;
            }
            let similarity = x.0[2..]
                .iter()
                .zip(&past.0[2..])
                .filter(|(a, b)| a == b)
                .count();
            p[*next] += (1usize << similarity) as f32 / (8. + age as f32);
        }
        let sum: f32 = p.iter().sum();
        p.map(|n| n / sum)
    }
    // A hard vote gives categorical and probabilistic experts equal scale.
    // The second challenger changes that choice only when recent, comparable
    // runs support one destination over all other outcomes combined.
    fn challengers(&self, x: Features, support: Distribution, pick: usize) -> [usize; 2] {
        if self.history.is_empty() {
            return [pick; 2];
        }
        let best = top(&support);
        let vote = if support[best] == support[pick] {
            pick
        } else {
            best
        };
        let mut counts = [0usize; N];
        for (past, next) in &self.history {
            if past.action() == x.action()
                && past.run_index() == x.run_index()
                && past.0[4] == x.0[4]
                && past.0[6] == x.0[6]
            {
                counts[*next] += 1;
            }
        }
        // A two-observation prior on the vote dampens rare transitions.
        let total = counts.iter().sum::<usize>();
        let route = counts
            .iter()
            .position(|n| 2 * n > total + 2)
            .unwrap_or(vote);
        [vote, route]
    }
    fn issue(&self, x: Features, base: [usize; 3], t: i64) -> V {
        let l = self.linear.predict(x);
        let m = self.network.predict(x);
        let experts = [
            point(base[0]),
            point(base[1]),
            point(base[2]),
            self.retrieve(x),
            std::array::from_fn(|i| l[i]),
            std::array::from_fn(|i| m[i]),
        ];
        let mut mix = [0.; N];
        let votes = experts.map(|p| top(&p));
        let mut support = [0.; N];
        for ((p, loss), vote) in experts.iter().zip(self.loss).zip(votes) {
            let weight = 0.01 + (-0.55 * loss).exp();
            support[vote] += weight;
            for (v, score) in mix.iter_mut().zip(p) {
                *v += score * weight
            }
        }
        // Seed the first trial with the workflow prior, before repetition has evidence.
        let pick = if self.history.is_empty() {
            base[0]
        } else {
            top(&mix)
        };
        json!({"v":VERSION,"at":t,"x":x.0,"votes":votes,"pick":pick,"shadow":self.challengers(x,support,pick),"switch":[l[N]>0.5,m[N]>0.5]})
    }
    fn settle(&mut self, trial: &V, target: usize, t: i64) -> Option<V> {
        if trial["v"] != VERSION || !age(t, &trial["at"], NEXT.2) {
            return None;
        }
        let x = Features::parse(serde_json::from_value(trial["x"].clone()).ok()?)?;
        let votes: [usize; EXPERTS] = serde_json::from_value(trial["votes"].clone()).ok()?;
        let pick = trial["pick"].as_u64()? as usize;
        let switches: [bool; 2] = serde_json::from_value(trial["switch"].clone()).ok()?;
        if pick >= N || votes.iter().any(|&v| v >= N) {
            return None;
        }
        let hits = votes.map(|v| v == target);
        for (loss, ok) in self.loss.iter_mut().zip(hits) {
            *loss = 0.94 * *loss + f32::from(!ok);
        }
        self.train(x, target);
        Some(json!([
            hits,
            pick == target,
            target != x.action(),
            pick != x.action(),
            switches
        ]))
    }
    fn train(&mut self, x: Features, target: usize) {
        self.linear.update(x, target);
        self.network.update(x, target);
        if self.history.len() == MEMORY {
            self.history.remove(0);
        }
        self.history.push((x, target));
    }
}

impl Frame<'_> {
    pub(super) fn adapt(
        &self,
        previous: &V,
        state: &mut V,
        goal: &str,
        outcome: &str,
        scores: &mut V,
    ) -> Result<Option<&'static str>> {
        let Some(x) = Features::encode(&state["recent"], self.host, goal, outcome) else {
            return Ok(None);
        };
        let old = &previous["engine"];

        // Save a compact input on abstention, never a fabricated vote.
        // advance() clones its prior state, so consume any old input first.
        state.as_object_mut().ok_or("selection")?.remove("sample");
        if arr(&state["trial"]["picks"]).is_empty() {
            state["sample"] = json!({"v":VERSION,"at":self.t,"x":x.0});
        }
        let base = arr(&state["trial"]["picks"]);
        let pending = if old.is_null() {
            &previous["sample"]
        } else {
            old
        };
        if pending.is_null() && base.is_empty() {
            return Ok(None);
        }
        let Some(mut engine) = Engine::load(self)? else {
            return Ok(None);
        };
        if let Some(settled) = engine.settle(old, x.action(), self.t) {
            engine.save(self)?;
            // Grade frozen choices only. Never recompute after training.
            if let [a, b] = arr(&old["shadow"])
                && let Some(last) = old["x"][1].as_u64().and_then(|v| v.checked_sub(1))
                && [a, b]
                    .iter()
                    .all(|v| v.as_u64().is_some_and(|i| i < N as u64))
            {
                scores["routing_v1"] = json!([a, b].map(|v| [v == x.action(), v != last]));
            }
            scores["ensemble_v1"] = settled;
        } else if pending["v"] == VERSION {
            if !age(self.t, &pending["at"], LEARN_SECONDS) {
                scores["training"] = json!("expired");
            } else if (old.is_null() || !age(self.t, &pending["at"], NEXT.2))
                && let Ok(indices) = serde_json::from_value(pending["x"].clone())
                && let Some(input) = Features::parse(indices)
            {
                engine.train(input, x.action());
                engine.save(self)?;
                scores["training"] = json!(if old.is_null() { "abstained" } else { "late" });
            }
        }
        let mut indices = [0; 3];
        if base.len() != indices.len() {
            return Ok(None);
        }
        for (slot, v) in indices.iter_mut().zip(base) {
            let Some(i) = TOOLS.iter().position(|a| v == *a) else {
                return Ok(None);
            };
            *slot = i;
        }
        let trial = engine.issue(x, indices, self.t);
        let pick = TOOLS[n(&trial["pick"]) as usize];
        state["engine"] = trial;
        Ok(Some(pick))
    }
}

#[cfg(test)]
mod tests;
