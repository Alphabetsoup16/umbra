//! Pure project-local decisions for shadow measurement. No I/O or live delivery.
use super::*;
pub(super) type Prob = Distribution;
pub(super) const MIN_SUPPORT: usize = 16;
pub(super) const BREAK_EVEN: f32 = 2. / 3.;
const SUGGEST: f32 = 0.85;
// One observable signal per decision. Never infer failure from an attempt,
// or file discovery from an unconfirmed tool argument.
#[derive(Clone, Copy)]
pub(super) enum Signal {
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
    pub(super) const NAMES: [&'static str; 10] = [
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

pub(super) fn mean(sum: f64, count: usize) -> Option<f64> {
    (count > 0).then(|| sum / count as f64)
}
// A wrong suggestion costs twice what a correct one earns. These policies
// only score observations. Neither can display or suppress a live hint.
#[derive(Default)]
pub(super) struct Policy {
    pub(super) issued: usize,
    pub(super) hits: usize,
    expected: f64,
}
impl Policy {
    pub(super) fn observe(&mut self, p: f32, hit: bool) {
        self.issued += 1;
        self.hits += usize::from(hit);
        self.expected += f64::from(p);
    }
    pub(super) fn net(&self) -> i64 {
        3 * self.hits as i64 - 2 * self.issued as i64
    }
    pub(super) fn report(&self, total: usize) -> V {
        json!({"issued":self.issued,"abstained":total-self.issued,"hits":self.hits,"simulated_net":self.net(),
        "confidence":mean(self.expected,self.issued),"precision":mean(self.hits as f64,self.issued)})
    }
}
#[derive(Default)]
pub(super) struct Grade {
    pub(super) hits: usize,
    pub(super) changed: usize,
    pub(super) alarms: usize,
    pub(super) brier: f64,
}
impl Grade {
    pub(super) fn add(&mut self, p: Prob, current: usize, label: usize) {
        let changed = current != label;
        let pick = models::top(&p);
        self.hits += usize::from(pick == label);
        self.changed += usize::from(changed && pick == label);
        self.alarms += usize::from(!changed && pick != current);
        self.brier += (f64::from(p[current]) - f64::from(!changed)).powi(2);
    }
    pub(super) fn report(&self, n: usize) -> V {
        json!({"hits":self.hits,"change_hits":self.changed,"false_alarms":self.alarms,"switch_brier":(n>0).then(||self.brier/n as f64)})
    }
}
// Per current operation, three kinds of disagreement (history repeats, workflow repeats, neither)
// crossed with which forecast more strongly prefers its own choice.
const BUCKETS: usize = 6 * N;
// One bit per case per training session, separately for each horizon.
// Signal and task are alternatives, never a sparse Cartesian product.
const TASK: usize = BUCKETS + 3 * Signal::NAMES.len();
const CONF: usize = TASK + 3 * assist::GOALS.len();
const DESTINATION: usize = CONF + 2 * 2 * 2 * 5;
const CELLS: usize = DESTINATION + N;
const _: () = assert!(CELLS <= u128::BITS as usize);
#[derive(Clone, Copy)]
pub(super) struct Contest {
    pub(super) bucket: usize,
    pub(super) history: usize,
    pub(super) workflow: usize,
}
impl Contest {
    fn new(h: Prob, w: Prob, last: usize) -> Option<Self> {
        let (history, workflow) = (models::top(&h), models::top(&w));
        if history == workflow {
            return None;
        }
        let kind = if history == last {
            0
        } else if workflow == last {
            1
        } else {
            2
        };
        let stronger = w[workflow] - w[history] > h[history] - h[workflow];
        Some(Self {
            bucket: 6 * last + 2 * kind + usize::from(stronger),
            history,
            workflow,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) struct Pair {
    pub(super) p: [Prob; 2],
    last: usize,
    available: bool,
    pub(super) contest: Option<Contest>,
}
impl Pair {
    pub(super) fn fallback(history: Prob, last: usize) -> Self {
        Self {
            available: false,
            ..Self::new(history, history, last)
        }
    }
    pub(super) fn new(history: Prob, learned: Prob, last: usize) -> Self {
        Self {
            p: [history, learned],
            available: true,
            last,
            contest: Contest::new(history, learned, last),
        }
    }
    // Pool only proposals to leave a repeat for the same destination.
    // Never mix "both switched" or history-led disagreements into this vote.
    fn departure(self) -> Option<usize> {
        self.contest
            .filter(|c| c.history == self.last)
            .map(|c| c.workflow)
    }
    fn confidence(&self, i: usize) -> usize {
        let p = self.p[i];
        let pick = models::top(&p);
        let group =
            4 * i + 2 * usize::from(self.contest.is_some()) + usize::from(pick != self.last);
        CONF + 5 * group + ((p[pick] * 5.) as usize).min(4)
    }
}

#[derive(Clone, Copy, Default)]
pub(super) struct Context {
    pub(super) signal: Option<Signal>,
    pub(super) task: Option<usize>,
}
impl Context {
    fn keys(self, c: Contest) -> [Option<usize>; 3] {
        let kind = (c.bucket % 6) / 2;
        [
            self.signal.map(|s| BUCKETS + 3 * s as usize + kind),
            self.task.map(|t| TASK + 3 * t + kind),
            Some(c.bucket),
        ]
    }
}

// Hold the operation-only control fixed. Context and confidence forget old
// votes after 64 distinct contributing sessions per cell, without a clock.
#[derive(Default, Clone, Copy)]
struct Recent {
    bits: u64,
    len: u8,
}
impl Recent {
    fn push(&mut self, positive: bool) {
        self.bits = (self.bits << 1) | u64::from(positive);
        self.len = (self.len + 1).min(u64::BITS as u8);
    }
    fn counts(self) -> [usize; 2] {
        let hit = self.bits.count_ones() as usize;
        [self.len as usize - hit, hit]
    }
}
pub(super) struct Router {
    votes: [[usize; 2]; BUCKETS],
    recent: [Recent; CELLS - BUCKETS],
}
impl Default for Router {
    fn default() -> Self {
        Self {
            votes: [[0; 2]; BUCKETS],
            recent: [Recent::default(); CELLS - BUCKETS],
        }
    }
}
impl Router {
    pub(super) fn support(&self) -> usize {
        self.votes.iter().flatten().sum()
    }
    pub(super) fn active(&self) -> usize {
        (0..BUCKETS).filter(|&k| self.use_workflow(k)).count()
    }
    fn vote(&mut self, key: usize, positive: bool, seen: &mut u128) {
        let bit = 1u128 << key;
        if *seen & bit != 0 {
            return;
        }
        *seen |= bit;
        if key < BUCKETS {
            self.votes[key][usize::from(positive)] += 1;
        } else {
            self.recent[key - BUCKETS].push(positive);
        }
    }
    fn learn(&mut self, key: usize, c: Contest, label: usize, seen: &mut u128) {
        if label == c.history || label == c.workflow {
            self.vote(key, label == c.workflow, seen);
        }
    }
    // Each client session has its own mask. Disagreements use only a
    // decisive result. Calibration also counts misses by both experts.
    pub(super) fn update(&mut self, pair: Pair, ctx: Context, label: usize, seen: &mut u128) {
        if !pair.available {
            return;
        }
        if let Some(c) = pair.contest {
            for key in ctx.keys(c).into_iter().flatten() {
                self.learn(key, c, label, seen);
            }
        }
        if let Some(dest) = pair.departure() {
            // A switch to the wrong destination also spends the session vote.
            self.vote(DESTINATION + dest, dest == label, seen);
        }
        for i in 0..2 {
            self.vote(pair.confidence(i), models::top(&pair.p[i]) == label, seen);
        }
    }
    // A conservative two-standard-error margin under a balanced vote.
    // This does not establish independence between sessions.
    fn choice(&self, key: usize) -> Option<bool> {
        let [a, b] = if key < BUCKETS {
            self.votes[key]
        } else {
            self.recent[key - BUCKETS].counts()
        };
        let n = a + b;
        (n >= MIN_SUPPORT && a.abs_diff(b) as f64 > 2. * (n as f64).sqrt()).then_some(b > a)
    }
    pub(super) fn use_workflow(&self, key: usize) -> bool {
        self.choice(key) == Some(true)
    }
    fn select(&self, pair: Pair, ctx: Context) -> (usize, usize) {
        if let Some(c) = pair.contest {
            for (source, key) in ctx.keys(c).into_iter().enumerate() {
                if let Some(w) = key.and_then(|k| self.choice(k)) {
                    return (usize::from(w), source);
                }
            }
        }
        (0, 3)
    }
    // Challenger only. Never override a supported contextual choice.
    fn specialist(&self, pair: Pair, d: &Decision) -> Option<usize> {
        let dest = pair.departure()?;
        if d.source != 3 {
            return None;
        }
        let [miss, hit] = self.recent[DESTINATION + dest - BUCKETS].counts();
        let n = miss + hit;
        // Lower bound of a two-standard-error score interval above break-even.
        let margin = 3. * hit as f64 - 2. * n as f64;
        (n >= MIN_SUPPORT && margin > 2. * (2. * n as f64).sqrt()).then_some(dest)
    }
    fn decide(&self, pair: Pair, ctx: Context) -> Decision {
        let (expert, source) = self.select(pair, ctx);
        let p = pair.p[expert];
        let pick = models::top(&p);
        let [miss, hit] = self.recent[pair.confidence(expert) - BUCKETS].counts();
        let n = miss + hit;
        // Calibration can veto a forecast, never raise its raw confidence.
        let confidence = (pair.available && p[pick].is_finite() && n >= MIN_SUPPORT)
            .then(|| p[pick].min((hit + 4) as f32 / (n + 8) as f32));
        let intervention = match confidence {
            Some(c) if c > BREAK_EVEN && pick < 2 && pick != pair.last => {
                if c >= SUGGEST {
                    Intervention::Suggest
                } else {
                    Intervention::Prepare
                }
            }
            _ => Intervention::Silent,
        };
        Decision {
            p,
            source,
            pick,
            confidence,
            intervention,
        }
    }
}
#[derive(Debug, PartialEq)]
enum Intervention {
    Silent,
    Prepare,
    Suggest,
}
struct Decision {
    p: Prob,
    source: usize,
    pick: usize,
    confidence: Option<f32>,
    intervention: Intervention,
}
#[derive(Default)]
pub(super) struct Reliability {
    n: usize,
    changes: usize,
    unavailable: usize,
    grades: [Grade; 4],
    sources: [usize; 4],
    wins: usize,
    losses: usize,
    specialist: Grade,
    opportunities: usize,
    overrides: usize,
    selective: Policy,
    raw: Policy,
    prepare: Policy,
    suggest: Policy,
}
impl Reliability {
    pub(super) fn score(&mut self, r: &Router, pair: Pair, ctx: Context, label: usize) {
        let d = r.decide(pair, ctx);
        let base = usize::from(pair.contest.is_some_and(|c| r.use_workflow(c.bucket)));
        let override_pick = r.specialist(pair, &d);
        self.opportunities += usize::from(pair.departure().is_some() && d.source == 3);
        self.overrides += usize::from(override_pick.is_some());
        self.specialist.add(
            if override_pick.is_some() {
                pair.p[1]
            } else {
                d.p
            },
            pair.last,
            label,
        );
        let hit = d.pick == label;
        let old = models::top(&pair.p[base]) == label;
        self.wins += usize::from(hit && !old);
        self.losses += usize::from(!hit && old);
        self.n += 1;
        self.unavailable += usize::from(!pair.available);
        self.changes += usize::from(label != pair.last);
        self.sources[d.source] += 1;
        for (g, q) in self
            .grades
            .iter_mut()
            .zip([pair.p[0], pair.p[1], pair.p[base], d.p])
        {
            g.add(q, pair.last, label);
        }
        if d.p[d.pick] > BREAK_EVEN {
            self.raw.observe(d.p[d.pick], hit);
        }
        if let Some(conf) = d.confidence.filter(|v| *v > BREAK_EVEN) {
            self.selective.observe(conf, hit);
            match d.intervention {
                Intervention::Silent => {}
                Intervention::Prepare => self.prepare.observe(conf, hit),
                Intervention::Suggest => self.suggest.observe(conf, hit),
            }
        }
    }
    pub(super) fn report(&self) -> V {
        let [signal, task, operation, fallback] = self.sources;
        let [history, learned, base, context] = &self.grades;
        json!({
        "evaluated":self.n,"changes":self.changes,"history_only":self.unavailable,
        "sources":{"signal":signal,"task":task,"operation":operation,"fallback":fallback},
        "wins":self.wins,"losses":self.losses,
        "history":history.report(self.n),"learned":learned.report(self.n),
        "operation":base.report(self.n),"context":context.report(self.n),
        "specialist":{"eligible":self.opportunities,"overrides":self.overrides,
            "grade":self.specialist.report(self.n)},
        "raw":self.raw.report(self.n),"calibrated":self.selective.report(self.n),
        "shadow":{"silent":self.n-self.prepare.issued-self.suggest.issued,
        "prepare":self.prepare.report(self.n),"suggest":self.suggest.report(self.n),
        "delivered":0,"tokens_saved":null,"tool_calls_saved":null}
        })
    }
}
// The teacher can see a completed turn. The student sees only the route,
// the ratio of verified source to packet bytes, and previous closed hours.
// The two never participate in live delivery or in workflow expert updates.
pub(in crate::predict::learning) struct EvidencePolicy;

impl EvidencePolicy {
    // Offline experiment eligibility only. Never authorizes delivery.
    pub(in crate::predict::learning) fn trial(choice: &str, band: usize) -> bool {
        choice == "prepare" || (choice == "cold" && band == 3)
    }

    // Charge a fixed envelope and a safety margin. Bytes are a proxy only.
    pub(in crate::predict::learning) fn cost(packet: i64) -> i64 {
        2 * (packet + 192)
    }

    pub(in crate::predict::learning) fn band(source: i64, packet: i64) -> usize {
        let cost = Self::cost(packet);
        [cost, cost * 2, cost * 4].partition_point(|&limit| limit <= source)
    }

    // Fit a monotone one-split classifier to the oracle votes. One hour has
    // at most one vote per band. Ties favor the more selective threshold.
    pub(in crate::predict::learning) fn fit(votes: [[i64; 2]; 4], band: usize) -> &'static str {
        if band == 0 {
            return "hold";
        }
        let mut best = (0, 4);
        let (mut yes, mut no) = (0, 0);
        for i in (1..=3).rev() {
            no += votes[i][0];
            yes += votes[i][1];
            let score = yes - 2 * no;
            if yes + no >= MIN_SUPPORT as i64 && score > best.0 {
                best = (score, i);
            }
        }
        let [losses, wins] = votes[band];
        if losses + wins < MIN_SUPPORT as i64 {
            "cold"
        } else if band >= best.1
            && wins > 2 * losses
            && (wins - losses) as f64 > 2. * ((wins + losses) as f64).sqrt()
        {
            "prepare"
        } else {
            "hold"
        }
    }
}

#[test]
fn evidence_uses_separate_support_and_respects_cost() {
    let mut v = [[0, 0]; 4];
    v[3] = [0, 60];
    v[2] = [12, 4];
    assert_eq!(EvidencePolicy::fit(v, 0), "hold");
    assert_eq!(EvidencePolicy::fit(v, 1), "cold");
    assert_eq!(EvidencePolicy::fit(v, 2), "hold");
    assert_eq!(EvidencePolicy::fit(v, 3), "prepare");
    v[3] = [6, 10];
    assert_eq!(EvidencePolicy::fit(v, 3), "hold");
    assert_eq!(EvidencePolicy::band(400, 100), 0);
    assert_eq!(EvidencePolicy::band(600, 100), 1);
}

#[test]
fn routing_requires_distinct_decisive_sessions_and_a_clear_lead() {
    let mut r = Router::default();
    let h = [0.6, 0.4, 0., 0., 0.];
    let w = [0.1, 0.9, 0., 0., 0.];
    assert!(Contest::new(h, h, 0).is_none());
    let c = Contest::new(h, w, 0).unwrap();
    let mut mask = 0;
    r.learn(c.bucket, c, 2, &mut mask);
    assert_eq!(mask, 0);
    for _ in 0..100 {
        r.learn(c.bucket, c, 1, &mut mask);
    }
    r.learn(c.bucket, c, 0, &mut mask);
    assert_eq!(r.votes[c.bucket], [0, 1]);
    for _ in 1..MIN_SUPPORT - 1 {
        r.learn(c.bucket, c, 1, &mut 0);
    }
    assert!(!r.use_workflow(c.bucket));
    r.learn(c.bucket, c, 1, &mut 0);
    assert!(r.use_workflow(c.bucket));
    for last in 1..N {
        let other = Contest::new(h, w, last).unwrap();
        r.learn(other.bucket, other, 0, &mut mask);
        assert_eq!(r.votes[other.bucket], [1, 0]);
        assert!(!r.use_workflow(other.bucket));
    }
    for _ in 0..MIN_SUPPORT {
        r.learn(c.bucket, c, 0, &mut 0);
    }
    assert!(!r.use_workflow(c.bucket));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn forecast() -> Pair {
        Pair::new([0.9, 0.1, 0., 0., 0.], [0.05, 0.95, 0., 0., 0.], 2)
    }
    fn teach(r: &mut Router, p: Pair, c: Context, y: usize, count: usize) {
        for _ in 0..count {
            r.update(p, c, y, &mut 0);
        }
    }

    #[test]
    fn specialist_needs_independent_precise_switches_and_preserves_control() {
        let mut r = Router::default();
        let ctx = Context::default();
        let offer = |last: usize| {
            let mut h = [0.; N];
            h[last] = 1.;
            Pair::new(h, [0., 1., 0., 0., 0.], last)
        };
        let p = offer(0);
        let mut seen = 0;
        for _ in 0..100 {
            r.update(p, ctx, 1, &mut seen);
        }
        assert_eq!(r.specialist(p, &r.decide(p, ctx)), None);
        teach(&mut r, offer(2), ctx, 1, MIN_SUPPORT - 1);
        let decision = r.decide(p, ctx);
        assert_eq!(decision.pick, 0);
        assert_eq!(r.specialist(p, &decision), Some(1));
        let mut scores = Reliability::default();
        scores.score(&r, p, ctx, 1);
        let report = scores.report();
        assert_eq!(report["specialist"]["grade"]["hits"], 1);
        assert_eq!(report["context"]["hits"], 0);
        assert_eq!(report["shadow"]["delivered"], 0);
        teach(&mut r, offer(3), ctx, 2, 4);
        assert_eq!(r.specialist(p, &decision), None);
        teach(&mut r, p, ctx, 0, 32);
        assert_eq!(r.specialist(p, &r.decide(p, ctx)), None);
    }

    #[test]
    fn evidence_then_task_then_operation_with_no_cross_horizon_support() {
        let p = forecast();
        let bare = Context::default();
        let task = Context {
            task: Some(2),
            ..bare
        };
        let failed = Context {
            signal: Some(Signal::Failure),
            ..task
        };
        let mut r = Router::default();
        teach(&mut r, p, bare, 1, 64);
        teach(&mut r, p, task, 0, 32);
        assert_eq!(r.select(p, bare), (1, 2));
        assert_eq!(r.select(p, task), (0, 1));
        teach(&mut r, p, failed, 1, MIN_SUPPORT - 1);
        assert_eq!(r.select(p, failed), (0, 1));
        teach(&mut r, p, failed, 1, 1);
        assert_eq!(r.select(p, failed), (1, 0));
        assert_eq!(
            r.select(
                p,
                Context {
                    signal: Some(Signal::Recovered),
                    ..task
                }
            ),
            (0, 1)
        );
        assert_eq!(Router::default().select(p, failed), (0, 3));
    }

    #[test]
    fn one_long_session_cannot_dominate_and_changed_habits_expire() {
        let p = forecast();
        for (a, b) in [
            (Signal::ReadNew, Signal::ReadAgain),
            (Signal::EditNew, Signal::EditAgain),
            (Signal::RetryFailure, Signal::Pass),
            (Signal::AfterToolError, Signal::ToolOk),
        ] {
            let mut r = Router::default();
            let mut mask = 0;
            let ctx = |s| Context {
                signal: Some(s),
                task: None,
            };
            for _ in 0..1000 {
                r.update(p, ctx(a), 1, &mut mask);
            }
            assert_eq!(r.support(), 1);
            assert_eq!(r.decide(p, ctx(a)).intervention, Intervention::Silent);
            teach(&mut r, p, ctx(a), 1, 64);
            teach(&mut r, p, ctx(b), 0, 64);
            assert_eq!(r.select(p, ctx(a)), (1, 0));
            assert_eq!(r.select(p, ctx(b)), (0, 0));
            teach(&mut r, p, ctx(a), 0, 64);
            assert_eq!(r.select(p, ctx(a)), (0, 0));
        }
    }

    #[test]
    fn confidence_only_vetoes_and_never_authorizes_work() {
        let ctx = Context::default();
        let mut r = Router::default();
        let agreed = |p: f32, last| {
            let a = [p, 1. - p, 0., 0., 0.];
            Pair::new(a, a, last)
        };
        let high = agreed(0.95, 2);
        teach(&mut r, high, ctx, 0, 64);
        assert_eq!(r.decide(high, ctx).intervention, Intervention::Suggest);
        assert_eq!(
            r.decide(Pair::fallback(high.p[0], 2), ctx).intervention,
            Intervention::Silent
        );
        assert_eq!(r.decide(forecast(), ctx).confidence, None);
        assert_eq!(r.decide(agreed(0.95, 0), ctx).confidence, None);
        let mid = agreed(0.76, 2);
        teach(&mut r, mid, ctx, 0, 64);
        assert_eq!(r.decide(mid, ctx).intervention, Intervention::Prepare);
        assert_eq!(
            r.decide(agreed(BREAK_EVEN, 2), ctx).intervention,
            Intervention::Silent
        );
        let edit = [0., 0., 1., 0., 0.];
        assert_eq!(
            r.decide(Pair::new(edit, edit, 0), ctx).intervention,
            Intervention::Silent
        );
        teach(&mut r, high, ctx, 2, 64);
        assert_eq!(r.decide(high, ctx).intervention, Intervention::Silent);
    }

    #[test]
    fn neither_correct_counts_for_confidence_but_never_votes_for_a_winner() {
        let mut r = Router::default();
        let p = forecast();
        teach(&mut r, p, Context::default(), 2, 64);
        assert_eq!(r.support(), 0);
        assert!(r.decide(p, Context::default()).confidence.unwrap() < 0.1);
        assert!(std::mem::size_of::<Router>() <= 2048);
    }
}
