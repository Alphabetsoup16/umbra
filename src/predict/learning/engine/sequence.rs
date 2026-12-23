//! Forward-only challengers. Nothing from replay is written to the live model.
//! One project, shared weights, independent recurrent state per stream.
use super::*;
use super::{prior, reliability::Signal};
use std::collections::{HashMap, VecDeque};

const H: usize = 12;
const INPUT: usize = WIDTH + 7;
const STREAMS: usize = 128;
const WORKFLOW: (&str, usize, i64) = WINDOWS[2];
const HORIZONS: [(&str, usize, i64); 2] = [NEXT, WORKFLOW];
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
        models::top(&self.logits(h))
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
        let top = |y: [f32; N + 1]| models::top::<N>(&std::array::from_fn(|i| y[i]));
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
    loss: f64,
    detected: usize,
    exact: usize,
    alarms: usize,
}
impl Timing {
    fn score(&mut self, probability: f64, destination: usize, changed: bool, label: usize) -> bool {
        self.loss += (probability - f64::from(changed)).powi(2);
        if probability <= 0.5 {
            return !changed;
        }
        self.detected += usize::from(changed);
        self.exact += usize::from(destination == label);
        self.alarms += usize::from(!changed);
        destination == label
    }
    fn report(&self, n: usize) -> V {
        json!({"switch_brier":(n>0).then(||self.loss/n as f64),
               "detected":self.detected,"change_hits":self.exact,"false_alarms":self.alarms})
    }
}

// Predict a switch separately from its destination. Hierarchical smoothing
// backs off sparse histories to this client's transitions in the same project.
type Counts = [u32; N];
fn neutral(a: usize) -> [f64; N] {
    let mut p = [0.5 / (N - 1) as f64; N];
    p[a] = 0.5;
    p
}
fn smooth(p: &mut [f64; N], counts: &Counts) {
    let total = counts.iter().sum::<u32>() as f64;
    for (q, count) in p.iter_mut().zip(counts) {
        *q = (8. * *q + f64::from(*count)) / (8. + total);
    }
}
fn alternative(mut distribution: [f64; N], a: usize) -> usize {
    distribution[a] = -1.;
    (1..N).fold(0, |i, j| {
        if distribution[j] > distribution[i] {
            j
        } else {
            i
        }
    })
}

// Forecast the first departure from the current operation. A return to
// that operation at step three must not erase an intervening departure.
const DEPARTURES: [(&str, usize, i64); 3] = [NEXT, ("extended", 1, LEARN_SECONDS), WORKFLOW];

// An entry into an activity and a continuation have different completion
// rates. Compare against action alone. Do not infer a task was successful.
#[derive(Clone, Copy)]
struct Departure {
    base: (f64, usize),
    candidate: (f64, usize),
    supported: bool,
}
#[derive(Default)]
struct Window {
    actions: [Counts; N],
    stages: [[Counts; 2]; N],
    signals: [[usize; 2]; Signal::NAMES.len()],
    all: Paired,
    later: Paired,
}
impl Window {
    fn issue(&self, a: usize, stage: Option<usize>) -> Departure {
        let mut p = neutral(a);
        smooth(&mut p, &self.actions[a]);
        let base = (1. - p[a], alternative(p, a));
        let evidence = stage
            .map(|i| &self.stages[a][i])
            .filter(|v| v.iter().any(|&n| n > 0));
        if let Some(counts) = evidence {
            smooth(&mut p, counts);
        }
        Departure {
            base,
            candidate: (1. - p[a], alternative(p, a)),
            supported: evidence.is_some(),
        }
    }
    fn settle(&mut self, t: &Trial, i: usize, target: usize, later: bool) {
        let a = t.x.action();
        self.all.score(t.departures[i], a, target);
        if later {
            self.later.score(t.departures[i], a, target);
        }
        self.actions[a][target] += 1;
        if let Some(stage) = t.stage {
            self.stages[a][stage][target] += 1;
        }
        // Audit the association separately. Extra cues must earn their place.
        if let Some(signal) = t.direction.signal {
            self.signals[signal as usize][usize::from(a != target)] += 1;
        }
    }
    fn report(&self) -> V {
        let signals: V = Signal::NAMES
            .into_iter()
            .zip(self.signals)
            .filter(|(_, v)| *v != [0, 0])
            .map(|(name, [same, changed])| {
                (
                    name.to_owned(),
                    json!({"observed":same+changed,"changed":changed}),
                )
            })
            .collect();
        json!({"online":self.all.report(),"later_online":self.later.report(),"signals":signals})
    }
}
#[derive(Default)]
struct Paired {
    base: Timing,
    candidate: Timing,
    evaluated: usize,
    supported: usize,
    changes: usize,
    wins: usize,
    losses: usize,
}
impl Paired {
    fn score(&mut self, f: Departure, a: usize, target: usize) {
        let changed = a != target;
        let old = self.base.score(f.base.0, f.base.1, changed, target);
        let new = self
            .candidate
            .score(f.candidate.0, f.candidate.1, changed, target);
        self.evaluated += 1;
        self.supported += usize::from(f.supported);
        self.changes += usize::from(changed);
        self.wins += usize::from(new && !old);
        self.losses += usize::from(old && !new);
    }
    fn report(&self) -> V {
        json!({"evaluated":self.evaluated,"changes":self.changes,"supported":self.supported,
        "wins":self.wins,"losses":self.losses,"action":self.base.report(self.evaluated),
        "completion":self.candidate.report(self.evaluated)})
    }
}

const BASE: u16 = N as u16 + 1;
#[derive(Default)]
struct Direction {
    calibration: [Calibration; Signal::NAMES.len()],
    action: [Counts; N],
    suffix: HashMap<u16, Counts>,
    duration: [[[Counts; 4]; 4]; N],
    slow_pairs: usize,
    slow_changes: usize,
    all: Comparison,
    later: Comparison,
}

#[derive(Clone, Copy)]
struct Forecast {
    local: Option<(f64, usize)>,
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
    fn issue(
        &self,
        x: Features,
        local: &Counts,
        pace: usize,
        last: u16,
        signal: Option<Signal>,
    ) -> Forecast {
        let a = x.action();
        let mut p = neutral(a);
        // Four operations at most. Nonzero digits keep different lengths distinct.
        let suffix = (last % BASE.pow(3)) * BASE + a as u16 + 1;
        smooth(&mut p, &self.action[a]);
        // Keep a matched one-step alternative as the destination control.
        let typical = alternative(p, a);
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
        let destination = alternative(p, a);
        let adjusted = signal.map_or(change, |s| self.calibration[s as usize].adjust(change));
        // Treat calibrated timing as eight observations, as in the project prior.
        // Keep the destination conditional on a switch, excluding repeats.
        let total = local.iter().sum::<u32>();
        let local = (total > 0).then(|| {
            let mut conditioned = p;
            smooth(&mut conditioned, local);
            let rate = (8. * adjusted + f64::from(total - local[a])) / (8. + f64::from(total));
            (rate, alternative(conditioned, a))
        });
        Forecast {
            local,
            signal,
            adjusted,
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
        json!({"shadow":true,"outside_horizon":{"observed":self.slow_pairs,"changes":self.slow_changes},"online":self.all.report(),"later_online":self.later.report()})
    }
}

#[derive(Default)]
struct Comparison {
    stages: [[usize; 2]; 2],
    timing: Timing,
    local: Timing,
    supported: usize,
    coverage: [usize; Signal::NAMES.len()],
    missed: Counts,
    misdirected: Counts,
    wins: usize,
    losses: usize,
    cases: usize,
    changes: usize,
    detected: usize,
    destinations: usize,
    typical: usize,
    watch: Timing,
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
        if let Some(signal) = f.signal {
            self.coverage[signal as usize] += 1;
        }
        if let Some(stage) = t.stage {
            self.stages[stage][0] += 1;
            self.stages[stage][1] += usize::from(changed);
        }
        let old = self.timing.score(f.adjusted, f.destination, changed, label);
        if changed && !old {
            if f.adjusted > 0.5 {
                self.misdirected[label] += 1;
            } else {
                self.missed[label] += 1;
            }
        }
        self.supported += usize::from(f.local.is_some());
        let (rate, destination) = f.local.unwrap_or((f.adjusted, f.destination));
        let new = self.local.score(rate, destination, changed, label);
        self.wins += usize::from(new && !old);
        self.losses += usize::from(!new && old);
        self.cases += 1;
        self.changes += usize::from(changed);
        self.watch.score(f.change, f.destination, changed, label);
        self.detected += usize::from(switch && changed);
        self.destinations += usize::from(f.destination == label);
        self.typical += usize::from(f.typical == label);
        self.alarms += usize::from(switch && !changed);
        self.exact += usize::from(switch && f.destination == label);
        self.linear_hits += usize::from(linear == label);
        self.linear_exact += usize::from(changed && linear == label);
        self.linear_alarms += usize::from(!changed && linear != label);
    }
    fn report(&self) -> V {
        let repeats = self.cases - self.changes;
        let mut timing = self.timing.report(self.cases);
        timing["coverage"] = Signal::NAMES
            .into_iter()
            .zip(self.coverage)
            .map(|(k, v)| (k.to_owned(), json!(v)))
            .collect();
        timing["misses_by_target"] = TOOLS
            .into_iter()
            .enumerate()
            .map(|(i, k)| {
                (
                    k.to_owned(),
                    json!({"timing":self.missed[i],"destination":self.misdirected[i]}),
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
        timing["completion"] = stages;
        let mut local = self.local.report(self.cases);
        local["supported"] = json!(self.supported);
        local["wins"] = json!(self.wins);
        local["losses"] = json!(self.losses);
        json!({"session":local,"timing":timing,"evaluated":self.cases,"changes":self.changes,"hits":repeats-self.alarms+self.exact,
            "change_hits":self.exact,"detected":self.detected,"false_alarms":self.alarms,
            "destination_hits_given_switch":self.destinations,"typical_destination_hits":self.typical,
            "switch_only":{"detected":self.watch.detected,"change_hits":self.watch.exact,"false_alarms":self.watch.alarms},
            "switch_brier":(self.cases>0).then(||self.watch.loss/self.cases as f64),
            "repeat_hits":repeats,"linear":{"hits":self.linear_hits,"change_hits":self.linear_exact,"false_alarms":self.linear_alarms}})
    }
}

struct Trial {
    pairs: [Option<reliability::Pair>; 2],
    neutral: State,
    stage: Option<usize>,
    departures: [Departure; DEPARTURES.len()],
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
    transitions: [Counts; N],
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
    alignment: alignment::Audit,
    windows: [Window; DEPARTURES.len()],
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
    let mut alignment = alignment::Probe::default();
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
    let mut prefix: HashMap<_, _> = events[..cut]
        .iter()
        .enumerate()
        .map(|(i, e)| ((s(&e["host"]), s(&e["session"])), (i + 1, [0u128; 2])))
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
        let mut training = prefix.get_mut(&(host, session));
        let session_key = training.as_ref().map(|entry| entry.0);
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
        // A slow follow-up is neither a repeat nor a graded next step.
        if let Some(t) = stream.pending.back()
            && at - t.at > NEXT.2
        {
            metrics.direction.slow_pairs += 1;
            metrics.direction.slow_changes += usize::from(t.x.action() != label);
        }
        // Require a complete window for both outcomes. Grading early
        // switches alone would systematically favour predicting a change.
        for (i, (_, steps, seconds)) in DEPARTURES.into_iter().enumerate() {
            if let Some(t) = stream.pending.iter().rev().nth(steps - 1)
                && at - t.at <= seconds
            {
                let target = stream
                    .pending
                    .range(stream.pending.len() - steps + 1..)
                    .map(|p| p.x.action())
                    .find(|&a| a != t.x.action())
                    .unwrap_or(label);
                metrics.windows[i].settle(t, i, target, index >= cut && later(t.at));
            }
        }
        // Grade the frozen vote, then update. Never rescore a pending
        // prediction with weights changed by another session.
        for (i, (_, steps, seconds)) in HORIZONS.into_iter().enumerate() {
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
                    if !session.is_empty() {
                        stream.transitions[t.x.action()][label] += 1;
                    }
                    metrics
                        .direction
                        .settle(t, label, index >= cut && later(t.at));
                }
                // This probe is independent of the continuously updating heads.
                // Freeze all parameters at the cut, including the codebook.
                if !session.is_empty() && reversals == 0 && (index < cut || held) {
                    alignment.settle(
                        &cell,
                        i,
                        &stream.pending,
                        label,
                        training.as_mut().map(|entry| &mut entry.1[i]),
                        &mut metrics.alignment,
                    );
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
        let neutral = if session.is_empty() || reversals > 0 {
            [0.; H]
        } else {
            input[..7].copy_from_slice(&x.neutral().0);
            cell.step(input, prev.map_or([0.; H], |t| t.neutral))
        };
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
            &stream.transitions[label],
            input[7] - WIDTH,
            prev.map_or(0, |t| t.direction.suffix),
            signal,
        );
        if stream.pending.len() == WORKFLOW.1 {
            stream.pending.pop_front();
        }
        let stage = stream
            .pending
            .back()
            .filter(|_| !session.is_empty())
            .map(|t| usize::from(t.x.action() == label));
        // Freeze the experts before intervening events can teach either one.
        let pairs = if !session.is_empty() && reversals == 0 && (index < cut || held) {
            alignment.issue(features, direction.suffix, public, &metrics.public)
        } else {
            [None; 2]
        };
        stream.pending.push_back(Trial {
            pairs,
            neutral,
            stage,
            departures: std::array::from_fn(|i| metrics.windows[i].issue(label, stage)),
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
    out["alignment"] = alignment.report();
    out["integrity"] = json!({"timestamp_reversals":reversals,"later_suppressed":reversals>0});
    for (host, m) in results {
        let departures: V = DEPARTURES
            .into_iter()
            .zip(m.windows)
            .map(|((name, _, _), w)| (name.to_owned(), w.report()))
            .collect();
        out["by_host"][host] = json!({"alignment":m.alignment.report(),"departures":departures,"direction":m.direction.report(),"verified_outcomes":m.outcomes.report(),"public_gru":m.public.report(),"next":m.tools[0].report(),"third":m.tools[1].report(),
            "check_after_action":{"evaluated":m.checks,"correct":m.correct,"prior_correct":m.baseline,
            "failures":m.failed,"detected":m.detected,"false_alarms":m.alarms}});
    }
    out
}

mod alignment;
