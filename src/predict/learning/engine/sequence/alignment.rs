//! Frozen transfer probe. Only the paired views of one observed prefix are
//! equivalent. Missing operations and similar-looking sessions are never pairs.
use super::*;
use reliability::{Contest, Context, Grade, Pair, Prob, Reliability, Router};

const K: usize = 8;
const ARMS: [&str; 9] = [
    "repeat",
    "frequency",
    "suffix",
    "direct",
    "neutral",
    "latent",
    "paired",
    "momentum",
    "routed",
];

fn current(suffix: u16) -> usize {
    (suffix % BASE) as usize - 1
}

fn probabilities<const M: usize>(head: &Head<M>, x: Readout) -> [f32; M] {
    let mut p = head.logits(x);
    models::softmax(&mut p);
    p
}

// The teacher sees just the completed three-action suffix, from zero state.
// No client, elapsed time, previous task, or information past the endpoint.
fn encode(cell: &Cell, actions: [usize; 3]) -> State {
    let ops = actions.map(|i| json!(TOOLS[i]));
    let mut h = [0.; H];
    for i in 1..=ops.len() {
        let x = Features::from_ops(&ops[..i], "", "", "").unwrap();
        let mut input = [0; 9];
        input[..7].copy_from_slice(&x.0);
        input[7] = WIDTH;
        input[8] = WIDTH + 4;
        h = cell.step(input, h);
    }
    h
}

#[derive(Default)]
struct Codebook {
    centers: [State; K],
    used: usize,
    counts: [Counts; K],
}
impl Codebook {
    fn nearest(&self, z: State) -> (usize, f32) {
        self.centers[..self.used]
            .iter()
            .enumerate()
            .map(|(i, c)| {
                (
                    i,
                    c.iter().zip(z).map(|(x, y)| (x - y).powi(2)).sum::<f32>(),
                )
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .unwrap_or((0, f32::INFINITY))
    }
    fn update(&mut self, z: State, label: usize) -> usize {
        let (mut i, d) = self.nearest(z);
        if self.used < K && d > 1e-6 {
            i = self.used;
            self.centers[i] = z;
            self.used += 1;
        }
        let rate = 1. / (1 + self.counts[i].iter().sum::<u32>()).min(32) as f32;
        for (w, v) in self.centers[i].iter_mut().zip(z) {
            *w += rate * (v - *w);
        }
        self.counts[i][label] += 1;
        i
    }
    fn decode(&self, p: [f32; K]) -> Prob {
        let mut out = [0.; N];
        for (mass, row) in p.into_iter().zip(self.counts) {
            let total = row.iter().sum::<u32>() as f32;
            for (v, n) in out.iter_mut().zip(row) {
                *v += mass * (n as f32 + 0.5) / (total + 0.5 * N as f32);
            }
        }
        out
    }
}

// Average all learned controls and challengers equally over the fit
// prefix. The faster EMA is used only as a training target.
#[derive(Default)]
struct Heads {
    direct: [Head<N>; 2],
    codes: [Head<K>; 3],
}

fn blend<const M: usize>(target: &mut Head<M>, source: &Head<M>, rate: f32) {
    for (a, b) in target.0.iter_mut().flatten().zip(source.0.iter().flatten()) {
        *a += rate * (b - *a);
    }
}

#[derive(Default)]
struct Expert {
    trust: Router,
    frequency: [Counts; N],
    suffix: HashMap<u16, Counts>,
    ready: bool,
}
impl Expert {
    fn record(&mut self, suffix: u16, label: usize) {
        self.ready = true;
        self.frequency[current(suffix)][label] += 1;
        for code in Direction::keys(suffix).take(2) {
            self.suffix.entry(code).or_default()[label] += 1;
        }
    }
    fn history(&self, suffix: u16) -> Prob {
        let counts = self.frequency[current(suffix)];
        let mut backoff = [1. / N as f64; N];
        smooth(&mut backoff, &counts);
        for code in Direction::keys(suffix).take(2) {
            if let Some(row) = self.suffix.get(&code) {
                smooth(&mut backoff, row);
            }
        }
        backoff.map(|p| p as f32)
    }
}
#[derive(Default)]
pub(super) struct Probe {
    third: Expert,
    next: Expert,
    book: Codebook,
    cache: [[[Option<State>; N]; N]; N],
    online: Heads,
    mean: Heads,
    teacher: Head<K>,
    fitted: usize,
    clients: u8,
}

// One gradient per pair with equal weight on both views, independent of order.
fn pair(head: &mut Head<K>, views: [Readout; 2], target: [f32; K]) {
    let [a, b] = views.map(|x| probabilities(head, x));
    for (i, row) in head.0.iter_mut().enumerate() {
        for (j, w) in row.iter_mut().enumerate() {
            models::adjust(
                w,
                0.5 * ((a[i] - target[i]) * views[0][j] + (b[i] - target[i]) * views[1][j]),
            );
        }
    }
}

impl Probe {
    fn fit(
        &mut self,
        views: [Readout; 2],
        client: usize,
        suffix: u16,
        future: State,
        label: usize,
    ) {
        let id = self.book.update(future, label);
        self.fitted += 1;
        self.clients |= 1 << client;
        self.third.record(suffix, label);
        for (head, view) in self.online.direct.iter_mut().zip(views) {
            head.train(view, label);
        }
        let [latent, paired, student] = &mut self.online.codes;
        latent.train(views[0], id);
        let hard: [f32; K] = std::array::from_fn(|i| f32::from(id == i));
        pair(paired, views, hard);
        let soft = probabilities(&self.teacher, views[1]);
        pair(
            student,
            views,
            std::array::from_fn(|i| 0.8 * hard[i] + 0.2 * soft[i]),
        );
        blend(&mut self.teacher, student, 0.02);
        let rate = 1. / self.fitted as f32;
        for (avg, online) in self.mean.direct.iter_mut().zip(&self.online.direct) {
            blend(avg, online, rate);
        }
        for (avg, online) in self.mean.codes.iter_mut().zip(&self.online.codes) {
            blend(avg, online, rate);
        }
    }
    fn workflow(&self, raw: Readout) -> Prob {
        self.book.decode(probabilities(&self.mean.codes[2], raw))
    }
    pub(super) fn issue(
        &self,
        raw: Readout,
        suffix: u16,
        vote: Option<prior::Vote>,
        prior: &prior::Audit,
    ) -> [Option<Pair>; 2] {
        [
            self.next.ready.then(|| {
                let history = self.next.history(suffix);
                // A check breaks the four-action prior. Score history on that
                // window, mark it unavailable for trust and intervention.
                vote.map_or_else(
                    || Pair::fallback(history, current(suffix)),
                    |v| Pair::new(history, prior.forecast(v, history), current(suffix)),
                )
            }),
            (self.book.used >= 2).then(|| {
                Pair::new(
                    self.third.history(suffix),
                    self.workflow(raw),
                    current(suffix),
                )
            }),
        ]
    }
    fn forecasts(
        &self,
        views: [Readout; 2],
        suffix: u16,
        pair: Pair,
    ) -> ([Prob; ARMS.len()], Option<(Contest, bool)>) {
        let [raw, neutral] = views;
        let current = current(suffix);
        let counts = self.third.frequency[current];
        let [history, workflow] = pair.p;
        let contest = pair.contest;
        let switched = contest.is_some_and(|c| self.third.trust.use_workflow(c.bucket));
        let routed = if switched { workflow } else { history };
        let total = counts.iter().sum::<u32>() as f32;
        let [latent, paired, _] = &self.mean.codes;
        (
            [
                std::array::from_fn(|i| f32::from(current == i)),
                counts.map(|v| (v as f32 + 0.5) / (total + 0.5 * N as f32)),
                history,
                probabilities(&self.mean.direct[0], raw),
                probabilities(&self.mean.direct[1], neutral),
                self.book.decode(probabilities(latent, raw)),
                self.book.decode(probabilities(paired, raw)),
                workflow,
                routed,
            ],
            contest.map(|c| (c, switched)),
        )
    }
    pub(super) fn settle(
        &mut self,
        cell: &Cell,
        horizon: usize,
        window: &VecDeque<Trial>,
        label: usize,
        mut training: Option<&mut u128>,
        score: &mut Audit,
    ) {
        let t = &window[window.len() - HORIZONS[horizon].1];
        let expert = if horizon == 0 {
            &mut self.next
        } else {
            &mut self.third
        };
        if let Some(pair) = t.pairs[horizon] {
            let context = Context {
                signal: t.direction.signal,
                task: t.x.task(),
            };
            if let Some(seen) = training.as_deref_mut() {
                expert.trust.update(pair, context, label, seen);
            } else {
                score.reliability[horizon].score(&expert.trust, pair, context, label);
            }
        }
        if horizon == 0 {
            if training.is_some() {
                self.next.record(t.direction.suffix, label);
            }
            return;
        }
        let client = t.x.0[4] - 16;
        let views = [readout(t.h, t.x), readout(t.neutral, t.x.neutral())];
        let actions = [window[1].x.action(), window[2].x.action(), label];
        // At most 125 categorical suffixes per report.
        let [a, b, c] = actions;
        let future = *self.cache[a][b][c].get_or_insert_with(|| encode(cell, actions));
        if training.is_some() {
            self.fit(views, client, t.direction.suffix, future, label);
        } else if let Some(pair) = t.pairs[horizon] {
            score.add(self, views, t.direction.suffix, label, future, pair);
        }
    }
    pub(super) fn report(&self) -> V {
        let votes: usize = self.third.trust.support();
        let active = self.third.trust.active();
        json!({"routing":{"session_votes":votes,"workflow_buckets":active,"shadow":true},
               "training_windows":self.fitted,"training_clients":self.clients.count_ones(),
               "prototypes":self.book.used,"support":self.book.counts.map(|x|x.iter().sum::<u32>())})
    }
}

#[derive(Default)]
pub(super) struct Audit {
    reliability: [Reliability; 2],
    disputes: usize,
    opportunities: usize,
    overrides: usize,
    wins: usize,
    losses: usize,
    cases: usize,
    changes: usize,
    grades: [Grade; ARMS.len()],
    codes: usize,
}
impl Audit {
    fn add(
        &mut self,
        model: &Probe,
        views: [Readout; 2],
        suffix: u16,
        label: usize,
        z: State,
        pair: Pair,
    ) {
        let current = current(suffix);
        let changed = current != label;
        self.cases += 1;
        self.changes += usize::from(changed);
        self.codes += usize::from(model.mean.codes[2].pick(views[0]) == model.book.nearest(z).0);
        let (forecasts, contest) = model.forecasts(views, suffix, pair);
        if let Some((c, switched)) = contest {
            self.disputes += 1;
            self.opportunities += usize::from(label == c.workflow);
            if switched {
                self.overrides += 1;
                self.wins += usize::from(label == c.workflow);
                self.losses += usize::from(label == c.history);
            }
        }
        for (grade, p) in self.grades.iter_mut().zip(forecasts) {
            grade.add(p, current, label);
        }
    }
    pub(super) fn report(&self) -> V {
        let mut out =
            json!({"evaluated":self.cases,"changes":self.changes,"prototype_hits":self.codes});
        for (name, g) in ARMS.into_iter().zip(&self.grades) {
            out[name] = g.report(self.cases);
        }
        out["reliability"] =
            json!({"next":self.reliability[0].report(),"third":self.reliability[1].report()});
        out["routing"] = json!({"disagreements":self.disputes,"available_wins":self.opportunities,"overrides":self.overrides,"wins":self.wins,"losses":self.losses});
        out
    }
}

#[test]
fn frozen_scores_preserve_predictions_and_count_both_errors() {
    let cell = Cell::default();
    let mut m = Probe::default();
    let x = Features::from_ops(&[json!("edit")], "codex", "debug", "passed").unwrap();
    let views = [x, x.neutral()].map(|f| readout([0.; H], f));
    let mut swapped = Probe::default();
    for i in 0..100 {
        let y = i % N;
        let z = encode(&cell, [1, 2, y]);
        m.fit(views, 0, 1, z, y);
        swapped.fit([views[1], views[0]], 0, 1, z, y);
    }
    assert_eq!(m.mean.codes[1].0, swapped.mean.codes[1].0);
    let pair = m.issue(views[0], 1, None, &prior::Audit::default())[1].unwrap();
    let before = m.forecasts(views, 1, pair).0;
    let mut audit = Audit::default();
    for i in 0..N {
        audit.add(&m, views, 1, i, encode(&cell, [0, 1, i]), pair);
    }
    assert_eq!(
        before,
        m.forecasts(
            views,
            1,
            m.issue(views[0], 1, None, &prior::Audit::default())[1].unwrap()
        )
        .0
    );
    for (p, g) in before.iter().zip(audit.grades) {
        assert!((p.iter().sum::<f32>() - 1.).abs() < 1e-5);
        assert_eq!(g.hits, 1);
        assert_eq!(g.alarms, g.changed);
        assert!((0.0..=N as f64).contains(&g.brier));
    }
    assert_eq!(audit.changes, N - 1);
    assert_eq!(m.fitted, 100);
}

#[test]
fn routed_scores_reconcile_on_wins_losses_and_neither() {
    let mut m = Probe::default();
    m.third.frequency[0][0] = 90;
    for row in &mut m.book.counts {
        row[1] = 100;
    }
    let views = [[0.; H + WIDTH]; 2];
    let pair = Pair::new(m.third.history(1), m.workflow(views[0]), 0);
    let c = pair.contest.unwrap();
    let mut a = Audit::default();
    a.add(&m, views, 1, 1, [0.; H], pair);
    for _ in 0..reliability::MIN_SUPPORT {
        m.third
            .trust
            .update(pair, Context::default(), c.workflow, &mut 0);
    }
    for y in [0, 1, 1, 2] {
        a.add(&m, views, 1, y, [0.; H], pair);
    }
    let report = a.report();
    assert_eq!(
        report["routing"],
        json!({"disagreements":5,"overrides":4,"available_wins":3,"wins":2,"losses":1})
    );
    assert_eq!(report["suffix"]["hits"], 1);
    assert_eq!(report["routed"]["hits"], 2);
    assert_eq!(report["routed"]["change_hits"], 2);
    assert_eq!(report["routed"]["false_alarms"], 1);
}
