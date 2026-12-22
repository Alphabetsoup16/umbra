//! Forward-only challengers. Nothing from replay is written to the live model.
//! One project, shared weights, independent recurrent state per stream.
use super::prior;
use super::*;
use std::collections::{HashMap, VecDeque};

const H: usize = 12;
const INPUT: usize = WIDTH + 7;
const STREAMS: usize = 128;
const HORIZONS: [(usize, i64); 2] = [(1, NEXT.2), (3, LEARN_SECONDS)];
type State = [f32; H];
type Input = [usize; 9];

// Fixed, reproducible GRU reservoir. Only its small output heads are fitted.
// This avoids storing activation tapes or optimizing on future examples.
struct Gate([[f32; H]; INPUT + H]);
impl Gate {
    fn apply(&self, x: Input, h: State) -> State {
        let mut y = [0.; H];
        for i in x {
            for (v, w) in y.iter_mut().zip(self.0[i]) {
                *v += w;
            }
        }
        for (a, row) in h.iter().zip(&self.0[INPUT..]) {
            for (v, w) in y.iter_mut().zip(row) {
                *v += a * w;
            }
        }
        y
    }
}
struct Cell {
    reset: Gate,
    keep: Gate,
    candidate: Gate,
}
impl Default for Cell {
    fn default() -> Self {
        let mut draw = models::seeded_weights(0.8);
        let mut gate = || Gate(std::array::from_fn(|_| std::array::from_fn(|_| draw())));
        Self {
            reset: gate(),
            keep: gate(),
            candidate: gate(),
        }
    }
}
impl Cell {
    fn step(&self, x: Input, h: State) -> State {
        let sigmoid = |a: f32| 1. / (1. + (-a).exp());
        let r = self.reset.apply(x, h).map(sigmoid);
        let z = self.keep.apply(x, h).map(sigmoid);
        let c = self
            .candidate
            .apply(x, std::array::from_fn(|i| h[i] * r[i]));
        std::array::from_fn(|i| z[i] * h[i] + (1. - z[i]) * c[i].tanh())
    }
}

// Keep simple transitions a single weight away from each output.
type Readout = [f32; H + WIDTH];
fn readout(h: State, x: Features) -> Readout {
    let mut y = [0.; H + WIDTH];
    y[..H].copy_from_slice(&h);
    for i in x.0 {
        y[H + i] = 1.;
    }
    y
}
struct Head<const K: usize>([Readout; K]);
impl<const K: usize> Default for Head<K> {
    fn default() -> Self {
        Self([[0.; H + WIDTH]; K])
    }
}
impl<const K: usize> Head<K> {
    fn logits(&self, h: Readout) -> [f32; K] {
        self.0
            .map(|row| row.iter().zip(h).map(|(w, a)| w * a).sum())
    }
    fn pick(&self, h: Readout) -> usize {
        let y = self.logits(h);
        (1..K).fold(0, |i, j| if y[j] > y[i] { j } else { i })
    }
    fn train(&mut self, h: Readout, label: usize) {
        let mut p = self.logits(h);
        models::softmax(&mut p);
        for (i, row) in self.0.iter_mut().enumerate() {
            let delta = p[i] - f32::from(i == label);
            for (w, a) in row.iter_mut().zip(h) {
                models::adjust(w, delta * a);
            }
        }
    }
}
#[derive(Default)]
struct Models {
    linear: Linear,
    network: Network,
    recurrent: Head<N>,
}
impl Models {
    fn predict(&self, x: Features, h: Readout) -> [usize; 4] {
        let top = |y: [f32; N + 1]| models::top(&std::array::from_fn(|i| y[i]));
        [
            x.action(),
            top(self.linear.predict(x)),
            top(self.network.predict(x)),
            self.recurrent.pick(h),
        ]
    }
    fn train(&mut self, x: Features, h: Readout, label: usize) {
        self.linear.update(x, label);
        self.network.update(x, label);
        self.recurrent.train(h, label);
    }
}
struct Trial {
    public: Option<prior::Vote>,
    at: i64,
    x: Features,
    h: State,
    votes: [[usize; 4]; 2],
    outcome: usize,
    prior: usize,
}
#[derive(Default)]
struct Stream {
    offer: Option<prior::Offer>,
    outcomes: outcomes::Trail,
    session: String,
    public: prior::State,
    receipt: Option<(i64, usize)>,
    recent: Vec<V>,
    pending: VecDeque<Trial>,
    last_check: Option<usize>,
}
#[derive(Default)]
struct Score {
    cases: usize,
    changes: usize,
    hits: [usize; 4],
    change_hits: [usize; 4],
}
impl Score {
    fn add(&mut self, votes: [usize; 4], label: usize, changed: bool) {
        self.cases += 1;
        self.changes += usize::from(changed);
        for (i, pick) in votes.into_iter().enumerate() {
            if label == pick {
                self.hits[i] += 1;
                self.change_hits[i] += usize::from(changed);
            }
        }
    }
    fn report(&self) -> V {
        let mut row = json!({"evaluated":self.cases,"changes":self.changes});
        for (i, key) in ["repeat", "linear", "neural", "gru"].iter().enumerate() {
            row[*key] = json!({"hits":self.hits[i],"change_hits":self.change_hits[i]});
        }
        row
    }
}
#[derive(Default)]
struct Metrics {
    outcomes: outcomes::Audit,
    public: prior::Audit,
    tools: [Score; 2],
    checks: usize,
    correct: usize,
    baseline: usize,
    failed: usize,
    detected: usize,
    alarms: usize,
}

pub(crate) fn evaluate(events: &[V]) -> V {
    let cell = Cell::default();
    let mut models: [Models; 2] = Default::default();
    let mut check = Head::<2>::default();
    let mut streams: HashMap<(&str, &str), Stream> = HashMap::new();
    let mut results: HashMap<&str, Metrics> = HashMap::new();
    let mut evictions = 0;
    let cut = events.len() * 7 / 10;
    let prefix: HashMap<_, _> = events[..cut]
        .iter()
        .enumerate()
        .map(|(i, e)| ((s(&e["host"]), s(&e["session"])), i + 1))
        .collect();
    for (index, e) in events.iter().enumerate() {
        let host = s(&e["host"]);
        let key = (host, s(&e["sid"]));
        let at = n(&e["at"]);
        if host.is_empty()
            || key.1.is_empty()
            || at <= 0
            || e["assigned"] != true
            || e["exposed"] == true
            || !matches!(s(&e["origin"]), "tool" | "runner")
            || !arr(&e["omit"]).is_empty()
        {
            streams.remove(&key);
            continue;
        }
        let Some(label) = TOOLS.iter().position(|a| e["action"] == *a) else {
            streams.remove(&key);
            continue;
        };
        if e["reset"] == true
            || e["blind_break"] == true
            || e["resumed"] == true
            || e["linked"] == true
        {
            streams.remove(&key);
        }
        if streams.len() == STREAMS && !streams.contains_key(&key) {
            // Deterministic tie-break for same-second receipts.
            if let Some((&old, _)) = streams
                .iter()
                .min_by_key(|(id, st)| (st.pending.back().map(|v| v.at), **id))
            {
                streams.remove(&old);
                evictions += 1;
            }
        }
        let stream = streams.entry(key).or_default();
        let metrics = results.entry(host).or_default();
        if stream
            .pending
            .back()
            .is_some_and(|t| !(0..=LEARN_SECONDS).contains(&(at - t.at)))
        {
            *stream = Stream::default();
        }
        let session = s(&e["session"]);
        if stream.session != session {
            *stream = Stream {
                session: session.to_owned(),
                ..Stream::default()
            };
        }
        let session_key = prefix.get(&(host, session)).copied();
        let held = index >= cut && !session.is_empty() && session_key.is_none();
        if !session.is_empty() {
            metrics.outcomes.observe(
                &mut stream.outcomes,
                e,
                stream.pending.back().map(|t| t.x.action()),
                index < cut,
                held,
            );
        }
        // Grade the frozen vote, then update. Never rescore a pending
        // prediction with weights changed by another session.
        for (i, (steps, seconds)) in HORIZONS.into_iter().enumerate() {
            if let Some(t) = stream.pending.iter().rev().nth(steps - 1)
                && at - t.at <= seconds
            {
                if i == 0
                    && let Some(v) = t.public
                    && let Some(offer) = metrics.public.grade(
                        v,
                        label,
                        t.votes[0][1],
                        session_key.filter(|_| index < cut && !session.is_empty()),
                        held,
                        at,
                    )
                {
                    // Only the most recent candidate can own a later receipt.
                    stream.offer = Some(offer);
                }
                // A third-action forecast cannot bridge a check or a long gap.
                if i == 1
                    && let Some(v) = t.public
                    && stream.pending.iter().all(|p| p.public.is_some())
                    && at - t.at <= NEXT.2
                {
                    metrics.public.third(v, label, t.votes[i][1], held);
                }
                metrics.tools[i].add(t.votes[i], label, label != t.x.action());
                models[i].train(t.x, readout(t.h, t.x), label);
            }
        }
        let outcome = s(&e["outcome"]);
        if e["action"] == "check" {
            stream.receipt = (e["origin"] == "runner"
                && matches!(s(&e["profile"]), "go" | "node" | "python")
                && matches!(outcome, "passed" | "failed"))
            .then_some((at, usize::from(outcome == "failed")));
            metrics
                .public
                .settle(&mut stream.offer, at, stream.receipt.map(|r| r.1));
        }
        if e["action"] == "check" && matches!(outcome, "passed" | "failed") {
            let failed = usize::from(outcome == "failed");
            if let Some(t) = stream.pending.back() {
                metrics.checks += 1;
                metrics.correct += usize::from(t.outcome == failed);
                metrics.baseline += usize::from(t.prior == failed);
                metrics.failed += failed;
                metrics.detected += failed * t.outcome;
                metrics.alarms += (1 - failed) * t.outcome;
                check.train(readout(t.h, t.x), failed);
            }
            stream.last_check = Some(failed);
        }
        if stream.recent.len() == 4 {
            stream.recent.remove(0);
        }
        stream.recent.push(e["action"].clone());
        let Some(x) = Features::from_ops(&stream.recent, host, s(&e["goal"]), outcome) else {
            continue;
        };
        let prev = stream.pending.back();
        let mut input = [0; 9];
        input[..7].copy_from_slice(&x.0);
        input[7] = WIDTH
            + match prev.map(|t| at - t.at) {
                None => 0,
                Some(0..=5) => 1,
                Some(6..=30) => 2,
                _ => 3,
            };
        input[8] = WIDTH + 4 + stream.last_check.unwrap_or(2);
        let h = cell.step(input, prev.map_or([0.; H], |t| t.h));
        let features = readout(h, x);
        let votes = std::array::from_fn(|i| models[i].predict(x, features));
        let receipt = stream
            .receipt
            .filter(|(t, _)| (0..=LEARN_SECONDS).contains(&(at - t)))
            .map(|(_, result)| result);
        let public = stream
            .public
            .next(x)
            .map(|v| v.context(prev.map(|t| at - t.at), receipt));
        if stream.pending.len() == 3 {
            stream.pending.pop_front();
        }
        stream.pending.push_back(Trial {
            public,
            at,
            x,
            h,
            votes,
            outcome: check.pick(features),
            prior: stream.last_check.unwrap_or(0),
        });
    }
    let mut out =
        json!({"version":1,"automatic_promotion":false,"evictions":evictions,"by_host":{}});
    for (host, m) in results {
        out["by_host"][host] = json!({"verified_outcomes":m.outcomes.report(),"public_gru":m.public.report(),"next":m.tools[0].report(),"third":m.tools[1].report(),
            "check_after_action":{"evaluated":m.checks,"correct":m.correct,"prior_correct":m.baseline,
            "failures":m.failed,"detected":m.detected,"false_alarms":m.alarms}});
    }
    out
}
