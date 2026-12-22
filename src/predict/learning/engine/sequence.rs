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
// One observable signal per decision. Never infer failure from an attempt,
// or file discovery from an unconfirmed tool argument.
#[derive(Clone, Copy)]
enum Signal {
    Pass,
    Failure,
    RetryFailure,
    Recovered,
    ReadNew,
    ReadAgain,
    EditNew,
    EditAgain,
    AfterToolError,
    ToolOk,
}
impl Signal {
    const NAMES: [&'static str; 10] = [
        "pass",
        "failure",
        "retry_failure",
        "recovered",
        "read_new",
        "read_again",
        "edit_new",
        "edit_again",
        "after_tool_error",
        "tool_ok",
    ];
}

#[derive(Default)]
struct Evidence(VecDeque<u128>);
impl Evidence {
    fn observe(&mut self, e: &V, receipt: Option<(bool, bool)>) -> Option<Signal> {
        if s(&e["session"]).is_empty() {
            return None;
        }
        if e["action"] == "check" {
            return receipt.map(|(previous, failed)| match (previous, failed) {
                (true, true) => Signal::RetryFailure,
                (true, false) => Signal::Recovered,
                (false, true) => Signal::Failure,
                (false, false) => Signal::Pass,
            });
        }
        if e["origin"] != "tool" {
            return None;
        }
        let edit = e["action"] == "edit";
        let ids = match s(&e["action"]) {
            "inspect" => arr(&e["observed"]),
            "edit" if e["tracked"] == true => arr(&e["edits"]),
            _ => return None,
        };
        let [id] = ids else { return None };
        let id = s(id);
        if id.len() != 32 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let file = u128::from_str_radix(id, 16).ok()?;
        let known = self.0.iter().position(|&f| f == file);
        let cold = self.0.is_empty();
        if let Some(i) = known {
            self.0.remove(i);
        } else if self.0.len() == 8 {
            self.0.pop_front();
        }
        self.0.push_back(file);
        if cold {
            return None;
        }
        Some(match (edit, known.is_some()) {
            (true, true) => Signal::EditAgain,
            (true, false) => Signal::EditNew,
            (false, true) => Signal::ReadAgain,
            (false, false) => Signal::ReadNew,
        })
    }
}

// Estimate the remaining error of the existing switch probability.
// Eight neutral pseudo-observations shrink sparse corrections toward zero.
#[derive(Default)]
struct Calibration {
    residual: f64,
    count: usize,
}
impl Calibration {
    fn adjust(&self, p: f64) -> f64 {
        (p + self.residual / (8. + self.count as f64)).clamp(0., 1.)
    }
}

#[derive(Default)]
struct Timing {
    // Index by actual destination. A late or absent switch and a wrong
    // destination are mutually exclusive errors.
    misses: [[usize; 2]; N],
    stages: [[usize; 2]; 2],
    coverage: [usize; Signal::NAMES.len()],
    loss: f64,
    detected: usize,
    exact: usize,
    alarms: usize,
}
impl Timing {
    fn score(&mut self, f: Forecast, changed: bool, label: usize, continuation: Option<bool>) {
        if changed && (f.adjusted <= 0.5 || f.destination != label) {
            self.misses[label][usize::from(f.adjusted > 0.5)] += 1;
        }
        if let Some(repeat) = continuation {
            let row = &mut self.stages[usize::from(repeat)];
            row[0] += 1;
            row[1] += usize::from(changed);
        }
        if let Some(signal) = f.signal {
            self.coverage[signal as usize] += 1;
        }
        self.loss += (f.adjusted - f64::from(changed)).powi(2);
        if f.adjusted > 0.5 {
            self.detected += usize::from(changed);
            self.exact += usize::from(f.destination == label);
            self.alarms += usize::from(!changed);
        }
    }
    fn report(&self, n: usize) -> V {
        let coverage: V = Signal::NAMES
            .into_iter()
            .zip(self.coverage)
            .map(|(k, v)| (k.to_owned(), json!(v)))
            .collect();
        let misses: V = TOOLS
            .into_iter()
            .zip(self.misses)
            .map(|(tool, [timing, destination])| {
                (
                    tool.to_owned(),
                    json!({"timing":timing,"destination":destination}),
                )
            })
            .collect();
        let stages: V = ["entry", "continuation"]
            .into_iter()
            .zip(self.stages)
            .map(|(stage, [evaluated, changes])| {
                (
                    stage.to_owned(),
                    json!({"evaluated":evaluated,"changes":changes}),
                )
            })
            .collect();
        json!({"misses_by_target":misses,"completion":stages,"coverage":coverage,"switch_brier":(n>0).then(||self.loss/n as f64),
               "detected":self.detected,"change_hits":self.exact,"false_alarms":self.alarms})
    }
}

// Predict a switch separately from its destination. Hierarchical smoothing
// backs off sparse histories to this client's transitions in the same project.
type Counts = [u32; N];
const BASE: u16 = N as u16 + 1;
#[derive(Default)]
struct Direction {
    calibration: [Calibration; Signal::NAMES.len()],
    action: [Counts; N],
    suffix: HashMap<u16, Counts>,
    duration: [[[Counts; 4]; 4]; N],
    all: Comparison,
    later: Comparison,
}

#[derive(Clone, Copy)]
struct Forecast {
    signal: Option<Signal>,
    adjusted: f64,
    suffix: u16,
    pace: usize,
    change: f64,
    pick: usize,
    destination: usize,
    typical: usize,
}

impl Direction {
    fn issue(&self, x: Features, pace: usize, last: u16, signal: Option<Signal>) -> Forecast {
        let a = x.action();
        let mut p = [0.5 / (N - 1) as f64; N];
        p[a] = 0.5;
        // Four operations at most. Nonzero digits keep different lengths distinct.
        let suffix = (last % BASE.pow(3)) * BASE + a as u16 + 1;
        let smooth = |p: &mut [f64; N], counts: &Counts| {
            let total = counts.iter().sum::<u32>() as f64;
            for (q, count) in p.iter_mut().zip(counts) {
                *q = (8.0 * *q + f64::from(*count)) / (8.0 + total);
            }
        };
        smooth(&mut p, &self.action[a]);
        // Keep a matched one-step alternative as the destination control.
        let alternative = |mut distribution: [f64; N]| {
            distribution[a] = -1.;
            (1..N).fold(0, |i, j| {
                if distribution[j] > distribution[i] {
                    j
                } else {
                    i
                }
            })
        };
        let typical = alternative(p);
        let mut timing = p;
        smooth(&mut timing, &self.duration[a][x.run_index()][pace]);
        for code in Self::keys(suffix) {
            if let Some(counts) = self.suffix.get(&code) {
                smooth(&mut p, counts);
            }
        }
        // The two views share labels. Pool their distributions rather than
        // treating overlapping observations as independent evidence.
        for (q, rate) in p.iter_mut().zip(timing) {
            *q = (*q + rate) * 0.5;
        }
        let pick = (0..N).fold(a, |i, j| if p[j] > p[i] { j } else { i });
        let change = 1. - p[a];
        let destination = alternative(p);
        Forecast {
            signal,
            adjusted: signal.map_or(change, |s| self.calibration[s as usize].adjust(change)),
            suffix,
            pace,
            change,
            pick,
            destination,
            typical,
        }
    }
    fn keys(code: u16) -> impl Iterator<Item = u16> {
        (2..=4)
            .take_while(move |&len| code >= BASE.pow(len - 1))
            .map(move |len| code % BASE.pow(len))
    }
    fn settle(&mut self, t: &Trial, label: usize, later: bool) {
        let x = t.x;
        let a = x.action();
        self.all.score(t, label);
        if later {
            self.later.score(t, label);
        }
        if let Some(signal) = t.direction.signal {
            let c = &mut self.calibration[signal as usize];
            c.residual += f64::from(a != label) - t.direction.change;
            c.count += 1;
        }
        self.action[a][label] += 1;
        for code in Self::keys(t.direction.suffix) {
            self.suffix.entry(code).or_default()[label] += 1;
        }
        self.duration[a][x.run_index()][t.direction.pace][label] += 1;
    }
    fn report(&self) -> V {
        json!({"shadow":true,"online":self.all.report(),"later_online":self.later.report()})
    }
}

#[derive(Default)]
struct Comparison {
    timing: Timing,
    cases: usize,
    changes: usize,
    loss: f64,
    detected: usize,
    destinations: usize,
    typical: usize,
    watch_hits: usize,
    watch_alarms: usize,
    watch_detected: usize,
    alarms: usize,
    exact: usize,
    linear_hits: usize,
    linear_exact: usize,
    linear_alarms: usize,
}
impl Comparison {
    fn score(&mut self, t: &Trial, label: usize) {
        let changed = t.x.action() != label;
        let linear = t.votes[0][1];
        let f = t.direction;
        let switch = f.pick != t.x.action();
        self.timing.score(f, changed, label, t.continuation);
        self.cases += 1;
        self.changes += usize::from(changed);
        self.loss += (f.change - f64::from(changed)).powi(2);
        self.detected += usize::from(switch && changed);
        self.destinations += usize::from(f.destination == label);
        self.typical += usize::from(f.typical == label);
        self.watch_hits += usize::from(f.change > 0.5 && f.destination == label);
        self.watch_detected += usize::from(f.change > 0.5 && changed);
        self.watch_alarms += usize::from(f.change > 0.5 && !changed);
        self.alarms += usize::from(switch && !changed);
        self.exact += usize::from(switch && f.destination == label);
        self.linear_hits += usize::from(linear == label);
        self.linear_exact += usize::from(changed && linear == label);
        self.linear_alarms += usize::from(!changed && linear != label);
    }
    fn report(&self) -> V {
        let repeats = self.cases - self.changes;
        json!({"timing":self.timing.report(self.cases),"evaluated":self.cases,"changes":self.changes,"hits":repeats-self.alarms+self.exact,
            "change_hits":self.exact,"detected":self.detected,"false_alarms":self.alarms,
            "destination_hits_given_switch":self.destinations,"typical_destination_hits":self.typical,
            "switch_only":{"detected":self.watch_detected,"change_hits":self.watch_hits,"false_alarms":self.watch_alarms},
            "switch_brier":(self.cases>0).then(||self.loss/self.cases as f64),
            "repeat_hits":repeats,"linear":{"hits":self.linear_hits,"change_hits":self.linear_exact,"false_alarms":self.linear_alarms}})
    }
}

struct Trial {
    continuation: Option<bool>,
    direction: Forecast,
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
    evidence: Evidence,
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
    direction: Direction,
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
    let reversals = events
        .windows(2)
        .filter(|p| n(&p[0]["at"]) > n(&p[1]["at"]))
        .count();
    let cutoff = cut.checked_sub(1).map(|i| n(&events[i]["at"])).unwrap_or(0);
    let later = |issued: i64| reversals == 0 && issued > cutoff;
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
        let held = index >= cut && later(at) && !session.is_empty() && session_key.is_none();
        let result = if !session.is_empty() {
            metrics.outcomes.observe(
                &mut stream.outcomes,
                e,
                stream.pending.back().map(|t| t.x.action()),
                index < cut,
                held,
            )
        } else {
            None
        };
        let mut signal = stream.evidence.observe(e, result);
        if !session.is_empty() && e["origin"] == "tool" && e["reset"] != true {
            if e["after_tool_error"] == true {
                signal = Some(Signal::AfterToolError);
            } else if signal.is_none() && e["tool_ok"] == true {
                signal = Some(Signal::ToolOk);
            }
        }
        // Grade the frozen vote, then update. Never rescore a pending
        // prediction with weights changed by another session.
        for (i, (steps, seconds)) in HORIZONS.into_iter().enumerate() {
            if let Some(t) = stream.pending.iter().rev().nth(steps - 1)
                && (0..=seconds).contains(&at.saturating_sub(t.at))
            {
                let held = held && later(t.at);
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
                if i == 0 {
                    metrics
                        .direction
                        .settle(t, label, index >= cut && later(t.at));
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
        let direction = metrics.direction.issue(
            x,
            input[7] - WIDTH,
            prev.map_or(0, |t| t.direction.suffix),
            signal,
        );
        if stream.pending.len() == 3 {
            stream.pending.pop_front();
        }
        let continuation = stream
            .pending
            .back()
            .filter(|_| !session.is_empty())
            .map(|v| v.x.action() == label);
        stream.pending.push_back(Trial {
            continuation,
            direction,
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
    out["integrity"] = json!({"timestamp_reversals":reversals,"later_suppressed":reversals>0});
    for (host, m) in results {
        out["by_host"][host] = json!({"direction":m.direction.report(),"verified_outcomes":m.outcomes.report(),"public_gru":m.public.report(),"next":m.tools[0].report(),"third":m.tools[1].report(),
            "check_after_action":{"evaluated":m.checks,"correct":m.correct,"prior_correct":m.baseline,
            "failures":m.failed,"detected":m.detected,"false_alarms":m.alarms}});
    }
    out
}
