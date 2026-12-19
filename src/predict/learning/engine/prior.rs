//! Public prior. Forward inference runs only on explicit reports. No user inputs
//! beyond categorical action history, cadence and verified receipt class.
use super::{Features, models, weights::*};
use serde_json::{Value, json};

const H: usize = 24;
const K: usize = 4;
use super::{extension, recurrent::Network};
#[derive(Default)]
pub(super) struct State {
    adapter: extension::State,
    h: [f32; H],
    previous: Option<usize>,
    run: usize,
    steps: usize,
}
const COMPACT: Network<24, 13, 4> = Network {
    input: &INPUT,
    hidden: &HIDDEN,
    bi: &BI,
    bh: &BH,
    out: &OUT,
    bo: &BO,
};
#[derive(Clone, Copy)]
pub(super) struct Prediction {
    pub next: [f32; K],
    pub extra: Option<(f32, [f32; K])>,
}
#[derive(Clone, Copy)]
pub(super) struct Vote {
    p: [f32; K],
    pub(super) predictions: [Prediction; extension::KEYS.len()],
    context: usize,
    step: usize,
    last: usize,
    run: usize,
}

impl State {
    pub(super) fn next(&mut self, x: Features) -> Option<Vote> {
        let a = x.action();
        // Training sequences stop at unsupported labels and use blocks of 48.
        if a >= K || self.steps == 48 {
            *self = Self::default();
        }
        if a >= K {
            return None;
        }
        self.run = if self.previous == Some(a) {
            (self.run + 1).min(3)
        } else {
            0
        };
        let indices = [a, 4 + self.previous.unwrap_or(4), 9 + self.run];
        self.previous = Some(a);
        self.steps += 1;
        let mut p = COMPACT.step(&mut self.h, &indices);
        models::softmax(&mut p);
        let predictions = self.adapter.next(indices, p);
        Some(Vote {
            predictions,
            context: 0,
            step: self.steps,
            p,
            last: a,
            run: self.run,
        })
    }
}

fn mean(sum: f64, count: usize) -> Option<f64> {
    (count > 0).then(|| sum / count as f64)
}
// A wrong suggestion costs twice what a correct one earns. These policies
// only score observations. Neither can display or suppress a live hint.
#[derive(Default)]
struct Policy {
    issued: usize,
    hits: usize,
    expected: f64,
}
impl Policy {
    fn observe(&mut self, p: f32, hit: bool) {
        self.issued += 1;
        self.hits += usize::from(hit);
        self.expected += f64::from(p);
    }
    fn net(&self) -> i64 {
        3 * self.hits as i64 - 2 * self.issued as i64
    }
    fn report(&self, total: usize) -> Value {
        json!({"issued":self.issued,"abstained":total-self.issued,"hits":self.hits,"simulated_net":self.net(),
        "confidence":mean(self.expected,self.issued),"precision":mean(self.hits as f64,self.issued)})
    }
}
#[derive(Default)]
struct Score {
    cases: usize,
    hits: usize,
    changes: usize,
    exact: usize,
    alarms: usize,
    surprise: usize,
    detected: usize,
    conditional_hits: usize,
    switch_error: f64,
    destination_error: f64,
    destinations: usize,
    brier: f64,
    standard: Policy,
    strict: Policy,
    repeat: usize,
    linear: usize,
}
impl Score {
    fn record(&mut self, v: Vote, label: usize, linear: usize) {
        let winner = (0..K).fold(0, |i, j| if v.p[j] > v.p[i] { j } else { i });
        let hit = winner == label;
        let changed = label != v.last;
        self.cases += 1;
        self.hits += usize::from(hit);
        self.linear += usize::from(linear == label);
        self.repeat += usize::from(!changed);
        self.changes += usize::from(changed);
        self.exact += usize::from(changed && hit);
        self.alarms += usize::from(!changed && winner != v.last);
        self.detected += usize::from(changed && winner != v.last);
        let mass: f64 =
            v.p.iter()
                .enumerate()
                .filter(|(i, _)| *i != v.last)
                .map(|(_, x)| f64::from(*x))
                .sum();
        self.switch_error += (mass - f64::from(changed)).powi(2);
        // A destination is scored only on real switches with nonzero support.
        if changed && mass > 0. {
            self.destinations += 1;
            let mut best = if v.last == 0 { 1 } else { 0 };
            for (i, &p) in v.p.iter().enumerate() {
                if i == v.last {
                    continue;
                }
                if p > v.p[best] {
                    best = i;
                }
                self.destination_error += (f64::from(p) / mass - f64::from(i == label)).powi(2);
            }
            self.conditional_hits += usize::from(best == label);
        }
        self.surprise += usize::from(v.p[label] < 0.1);
        self.brier +=
            v.p.iter()
                .enumerate()
                .map(|(i, p)| (f64::from(*p) - f64::from(i == label)).powi(2))
                .sum::<f64>();
        // One speculative alternative compared to silence. No work is executed.
        if winner != v.last && v.p[winner] > 2. / 3. {
            self.standard.observe(v.p[winner], hit);
            if v.p[winner] > 0.8 {
                self.strict.observe(v.p[winner], hit);
            }
        }
    }
    fn report(&self) -> Value {
        json!({"evaluated":self.cases,"hits":self.hits,"changes":self.changes,"change_hits":self.exact,
        "switch":{"detected":self.detected,"missed":self.changes-self.detected,
          "wrong_destination":self.detected-self.exact,"brier":mean(self.switch_error,self.cases)},
        "destination":{"evaluated":self.destinations,"hits":self.conditional_hits,"brier":mean(self.destination_error,self.destinations)},
        "false_alarms":self.alarms,"surprises":self.surprise,"linear_hits":self.linear,"repeat_hits":self.repeat,
        "brier":mean(self.brier,self.cases),"simulated_net":self.standard.net(),"issued":self.standard.issued,"rewarded":self.standard.hits,
        "policies":{"silence_net":0,"above_two_thirds":self.standard.report(self.cases),"above_80pct":self.strict.report(self.cases)},"missed_changes":self.changes-self.exact})
    }
}
// Per-project, per-host posterior. Use observed/expected class ratios with
// pseudo-counts so poorly supported categories stay near the frozen prior.
#[derive(Default)]
struct Layer {
    sessions: [usize; 3],
    seen: usize,
    actual: [usize; K],
    expected: [f32; K],
}
const MIN_SUPPORT: usize = 16;
impl Layer {
    fn fit(&mut self, p: [f32; K], label: usize, session: usize) {
        if !self.sessions.contains(&session)
            && let Some(slot) = self.sessions.iter_mut().find(|n| **n == 0)
        {
            *slot = session;
        }
        self.seen += 1;
        self.actual[label] += 1;
        for (x, v) in self.expected.iter_mut().zip(p) {
            *x += v
        }
    }
    fn adjust(&self, mut p: [f32; K]) -> [f32; K] {
        if self.seen < MIN_SUPPORT {
            return p;
        }
        for (i, x) in p.iter_mut().enumerate() {
            *x *= ((self.actual[i] as f32 + 8.) / (self.expected[i] + 8.)).clamp(0.5, 2.);
        }
        let sum = p.iter().sum::<f32>();
        p.map(|x| x / sum)
    }
}

#[derive(Default)]
struct Heads {
    general: Score,
    third: Score,
    switch_loss: f64,
    implicit_loss: f64,
}
impl Heads {
    fn record(&mut self, v: Vote, pred: Prediction, label: usize, linear: usize) {
        self.general
            .record(Vote { p: pred.next, ..v }, label, linear);
        let Some((switch, _)) = pred.extra else {
            return;
        };
        let target = f64::from(label != v.last);
        self.switch_loss += (f64::from(switch) - target).powi(2);
        self.implicit_loss += (1. - f64::from(pred.next[v.last]) - target).powi(2);
    }
    fn report(&self) -> Value {
        if !extension::HAS_AUXILIARY {
            return json!({"next":self.general.report()});
        }
        let n = self.general.cases;
        json!({"next":self.general.report(),"third":self.third.report(),
    "switch_brier":(n>0).then(||self.switch_loss/n as f64),
    "implicit_switch_brier":(n>0).then(||self.implicit_loss/n as f64)})
    }
}

impl Vote {
    pub(super) fn context(mut self, delay: Option<i64>, receipt: Option<usize>) -> Self {
        // An unknown prior delay or outcome is its own bucket.
        let pace = match delay {
            Some(0..=5) => 0,
            Some(6..=30) => 1,
            _ => 2,
        };
        self.context = pace * 3 + receipt.unwrap_or(2);
        self
    }
}
#[derive(Default)]
struct Experiment {
    all: Heads,
    later: Heads,
    local: Score,
    supported: Score,
    supported_count: usize,
    // Per previous action, cadence and typed result. No identifiers or disk writes.
    layers: [[[Layer; 3]; 3]; K],
    adjusted: usize,
}
impl Experiment {
    fn grade(
        &mut self,
        v: Vote,
        pred: Prediction,
        label: usize,
        linear: usize,
        train: Option<usize>,
        held: bool,
    ) {
        self.all.record(v, pred, label, linear);
        let layer = &mut self.layers[v.last][v.context / 3][v.context % 3];
        if let Some(session) = train {
            layer.fit(pred.next, label, session);
        }
        if held {
            self.later.record(v, pred, label, linear);
            self.adjusted += usize::from(layer.seen >= MIN_SUPPORT);
            let adjusted = layer.adjust(pred.next);
            let independent = layer.seen >= MIN_SUPPORT && layer.sessions[2] != 0;
            self.supported_count += usize::from(independent);
            self.supported.record(
                Vote {
                    p: if independent { adjusted } else { pred.next },
                    ..v
                },
                label,
                linear,
            );
            self.local.record(Vote { p: adjusted, ..v }, label, linear);
        }
    }
    fn report(&self) -> Value {
        json!({"all":self.all.report(),"later":self.later.report(),"personalized_later":self.local.report(),
    "supported_later":self.supported.report(),"supported_adjustments":self.supported_count,"adjusted":self.adjusted,"silence_net":0,"shadow":true,"persistent":false})
    }
}

#[derive(Default)]
pub(super) struct Audit {
    experiments: [Experiment; extension::KEYS.len()],
    all: Score,
    later: Score,
    natural: [[usize; K]; K],
    capped: [[usize; K]; K],
    matched: usize,
    control_hits: usize,
    capped_hits: usize,
    discounted: usize,
}
impl Audit {
    pub(super) fn third(&mut self, v: Vote, label: usize, linear: usize, held: bool) {
        if label >= K || v.step > 46 {
            return;
        }
        for (trial, pred) in self.experiments.iter_mut().zip(v.predictions) {
            if let Some((_, p)) = pred.extra {
                let x = Vote { p, ..v };
                trial.all.third.record(x, label, linear);
                if held {
                    trial.later.third.record(x, label, linear);
                }
            }
        }
    }

    pub(super) fn grade(
        &mut self,
        v: Vote,
        label: usize,
        linear: usize,
        train: Option<usize>,
        held: bool,
    ) {
        if label >= K {
            return;
        }
        for (trial, pred) in self.experiments.iter_mut().zip(v.predictions) {
            trial.grade(v, pred, label, linear, train, held);
        }
        self.all.record(v, label, linear);
        if train.is_some() {
            self.natural[v.last][label] += 1;
            if v.run < 3 || label != v.last {
                self.capped[v.last][label] += 1;
            } else {
                self.discounted += 1;
            }
        }
        if held {
            self.later.record(v, label, linear);
            let pick = |table: &[[usize; K]; K]| {
                let row = table[v.last];
                (0..K).fold(v.last, |i, j| if row[j] > row[i] { j } else { i })
            };
            self.matched += 1;
            self.control_hits += usize::from(pick(&self.natural) == label);
            self.capped_hits += usize::from(pick(&self.capped) == label);
        }
    }
    pub(super) fn report(&self) -> Value {
        let mut out = json!({"shadow":true,"model":extension::KEYS[0],"all":self.all.report(),"later":self.later.report(),
        "weighting":{"discounted":self.discounted,"evaluated":self.matched,"natural_hits":self.control_hits,"capped_hits":self.capped_hits}});
        for (key, trial) in extension::KEYS.iter().zip(&self.experiments) {
            out[*key] = trial.report();
        }
        out
    }
}

#[test]
fn frozen_export_matches_independent_reference() {
    let golden: [[f32; 4]; 30] = [
        [0.3696497, 0.5571657, 0.0419465, 0.0312381],
        [0.2284332, 0.5006047, 0.2400758, 0.0308863],
        [0.0768458, 0.3036954, 0.4902561, 0.1292028],
        [0.0537333, 0.2982784, 0.562173, 0.0858154],
        [0.053594, 0.2576975, 0.6511389, 0.0375696],
        [0.0503572, 0.1989614, 0.7216377, 0.0290436],
        [0.0403771, 0.190841, 0.295604, 0.4731779],
        [0.0502955, 0.3325818, 0.4750854, 0.1420374],
        [0.051165, 0.2622641, 0.0955365, 0.5910343],
        [0.0380136, 0.1815567, 0.208871, 0.5715587],
        [0.0507837, 0.1546501, 0.1802902, 0.614276],
        [0.3249431, 0.3902935, 0.0998339, 0.1849295],
        [0.1592571, 0.47117, 0.2289887, 0.1405843],
        [0.2837021, 0.5114808, 0.09683, 0.1079871],
        [0.0908683, 0.140907, 0.2399573, 0.5282674],
        [0.0801116, 0.2229186, 0.59806, 0.0989099],
        [0.1044185, 0.7032381, 0.1448875, 0.0474559],
        [0.0738366, 0.6868194, 0.1858449, 0.053499],
        [0.0898737, 0.7331951, 0.1338762, 0.043055],
        [0.0843178, 0.7935756, 0.0888369, 0.0332697],
        [0.0301083, 0.3490066, 0.4885223, 0.1323626],
        [0.0278785, 0.3145355, 0.499803, 0.157783],
        [0.0119857, 0.1635802, 0.7308506, 0.0935835],
        [0.0122642, 0.1668753, 0.7955475, 0.0253129],
        [0.0172782, 0.3285924, 0.6177362, 0.0363931],
        [0.033427, 0.2714313, 0.3310134, 0.3641282],
        [0.3696497, 0.5571657, 0.0419465, 0.0312381],
        [0.0648795, 0.2020693, 0.6014628, 0.1315884],
        [0.2200532, 0.5184333, 0.2338112, 0.0277023],
        [0.1674481, 0.2133624, 0.5553495, 0.06384],
    ];
    let mut rows = golden.iter();
    for s in ["01222231", "33301021", "11112", "22113", "0202"] {
        let mut state = State::default();
        for c in s.bytes() {
            let a = usize::from(c - b'0');
            let vote = state
                .next(Features([0, 1 + a, 11, 12, 20, 27, 28]))
                .unwrap();
            for (p, g) in vote.p.iter().zip(rows.next().unwrap()) {
                assert!((p - g).abs() < 1e-5);
            }
        }
    }
    assert!(rows.next().is_none());
}
#[test]
fn layer_shrinks() {
    let mut layer = Layer::default();
    let p = [0.25; 4];
    for _ in 0..15 {
        layer.fit(p, 1, 1);
    }
    assert_eq!(layer.adjust(p), p);
    layer.fit(p, 1, 1);
    let q = layer.adjust(p);
    assert!(q[1] > p[1] && (q.iter().sum::<f32>() - 1.).abs() < 1e-6);
}

#[test]
fn switching_and_destination_have_distinct_denominators() {
    let mut score = Score::default();
    let mut v = State::default()
        .next(Features([0, 1, 11, 12, 20, 27, 28]))
        .unwrap();
    assert!(score.report()["switch"]["brier"].is_null());
    v.p = [0.6, 0.3, 0.1, 0.];
    score.record(v, 1, 0);
    v.p = [0.1, 0.7, 0.2, 0.];
    for y in [0, 1, 2] {
        score.record(v, y, 0);
    }
    v.p = [1., 0., 0., 0.];
    score.record(v, 3, 0);
    let x = score.report();
    assert_eq!(x["switch"]["detected"], 2);
    assert_eq!(x["switch"]["missed"], 2);
    assert_eq!(x["switch"]["wrong_destination"], 1);
    assert_eq!(x["destination"]["evaluated"], 3);
    assert_eq!(x["destination"]["hits"], 2);
    assert_eq!(x["false_alarms"], 1);
}

#[test]
fn confidence_requires_a_switch_and_strictly_exceeds_cutoff() {
    let mut s = Score::default();
    let mut v = State::default()
        .next(Features([0, 1, 11, 12, 20, 27, 28]))
        .unwrap();
    assert!(s.strict.report(0)["precision"].is_null());
    for (p, y) in [(0.01, 0), (2. / 3., 1), (0.8, 1), (0.9, 0)] {
        v.p = [1. - p, p, 0., 0.];
        s.record(v, y, 0);
    }
    assert_eq!((s.standard.issued, s.standard.net()), (2, -1));
    assert_eq!((s.strict.issued, s.strict.net()), (1, -2));
    assert_eq!(s.standard.report(4)["abstained"], 2);
}
