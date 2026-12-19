//! Numeric, replaceable project model. Only the caller can create a trial.
//! Freeze each expert's vote before seeing the next operation. Receipt order
//! controls updates, so delayed labels never rewrite previously issued scores.
use super::*;
mod models;
mod storage;
use models::{Distribution, Learner, Linear, Network, top};
const N: usize = TOOLS.len();
const WIDTH: usize = 31;
const MEMORY: usize = 32;
const EXPERTS: usize = 6;
pub(crate) const NAMES: [&str; EXPERTS] = ["raw", "repeat", "common", "memory", "linear", "neural"];
const VERSION: i64 = 1;
#[derive(Clone, Copy)]
struct Features([usize; 7]);
impl Features {
    fn action(self) -> usize {
        self.0[1] - 1
    }
    fn parse(a: [usize; 7]) -> Option<Self> {
        let ranges = [0..1, 1..6, 6..12, 12..16, 16..21, 21..28, 28..WIDTH];
        a.iter()
            .zip(ranges)
            .all(|(i, r)| r.contains(i))
            .then_some(Self(a))
    }
    fn encode(recent: &V, host: &str, goal: &str, outcome: &str) -> Option<Self> {
        let ops = arr(recent);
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
        for (p, loss) in experts.iter().zip(self.loss) {
            // Discounted mistakes, with a small floor so a specialist can recover.
            let weight = 0.01 + (-0.55 * loss).exp();
            for (v, score) in mix.iter_mut().zip(p) {
                *v += score * weight
            }
        }
        let votes = experts.map(|p| top(&p));
        // Seed the first trial with the workflow prior, before repetition has evidence.
        let pick = if self.history.is_empty() {
            base[0]
        } else {
            top(&mix)
        };
        json!({"v":VERSION,"at":t,"x":x.0,"votes":votes,"pick":pick,"switch":[l[N]>0.5,m[N]>0.5]})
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
        self.linear.update(x, target);
        self.network.update(x, target);
        if self.history.len() == MEMORY {
            self.history.remove(0);
        }
        self.history.push((x, target));
        Some(json!([
            hits,
            pick == target,
            target != x.action(),
            pick != x.action(),
            switches
        ]))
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
        let base = arr(&state["trial"]["picks"]);
        if old.is_null() && base.is_empty() {
            return Ok(None);
        }
        let Some(mut engine) = Engine::load(self)? else {
            return Ok(None);
        };
        if let Some(settled) = engine.settle(old, x.action(), self.t) {
            engine.save(self)?;
            scores["ensemble_v1"] = settled;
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
