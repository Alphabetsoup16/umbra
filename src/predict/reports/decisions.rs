//! Session-disjoint holdout and chronological comparisons of categorical forecasts.
use super::*;
use std::collections::VecDeque;
pub(super) const ROLES: [&str; 3] = ["request", "interaction", "agent"];
pub(super) const TOOLS: [&str; 5] = ["search", "inspect", "edit", "attempt", "check"];
pub(super) const REQUESTS: [&str; 10] = [
    "debug",
    "implement",
    "verify",
    "review",
    "locate",
    "compare",
    "explain",
    "commit",
    "push",
    "deploy",
];
pub(super) type Counts<'a> = Map<&'a str, f64>;
#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug)]
pub(super) struct Key<'a> {
    pub role: &'a str,
    pub goal: &'a str,
    pub signal: &'a str,
    pub mask: i64,
    pub feedback: &'a str,
    pub need: i64,
}
impl<'a> Key<'a> {
    pub fn parse(c: &'a V) -> Option<Self> {
        let k = &c["key"];
        Some(Self {
            role: k[0].as_str()?,
            goal: k[1].as_str()?,
            signal: k[2].as_str()?,
            mask: k[3].as_i64()?,
            feedback: s(&k[4]),
            need: n(&k[5]),
        })
    }
    fn successor(self, action: &'a str) -> Self {
        Self {
            role: "agent",
            signal: action,
            feedback: if action == "edit" {
                "none"
            } else {
                self.feedback
            },
            need: if action == "edit" && self.mask & 2 == 0 {
                1
            } else {
                self.need
            },
            ..self
        }
    }
    pub fn labels(self) -> Vec<&'static str> {
        crate::predict::learning::labels(self.role, self.mask)
    }
}
#[derive(Clone)]
pub(super) struct Forecast {
    pub probs: Vec<(&'static str, f64)>,
    pub support: f64,
}
impl Forecast {
    pub fn new(key: Key, counts: Option<&Counts>) -> Self {
        Self::smooth(key, &[counts], 1.)
    }
    pub fn smooth(key: Key, levels: &[Option<&Counts>], strength: f64) -> Self {
        let labels = key.labels();
        let mut probs = labels
            .iter()
            .map(|&x| (x, 1. / labels.len() as f64))
            .collect::<Vec<_>>();
        let mut support = 0.;
        for level in levels {
            let count = |x: &str| {
                level
                    .and_then(|table| table.get(x))
                    .copied()
                    .unwrap_or_default()
            };
            support = labels.iter().map(|x| count(x)).sum();
            for (x, p) in &mut probs {
                *p = (count(x) + strength * *p) / (support + strength)
            }
        }
        Self { probs, support }
    }
    pub fn top(&self) -> &'static str {
        self.probs
            .iter()
            .reduce(|a, b| if b.1 > a.1 { b } else { a })
            .map_or("", |p| p.0)
    }
    pub fn prob(&self, x: &str) -> f64 {
        self.probs.iter().find(|p| p.0 == x).map_or(0., |p| p.1)
    }
    pub fn ranked(&self) -> Option<&'static str> {
        let top = self.top();
        if self.support < 5. || self.prob(top) < 0.55 {
            return None;
        }
        let entropy = self.probs.iter().map(|(_, p)| -p * p.log2()).sum::<f64>()
            / (self.probs.len() as f64).log2();
        (entropy <= 0.75).then_some(top)
    }
    pub fn error(&self, actual: &str) -> f64 {
        self.probs
            .iter()
            .map(|(x, p)| (p - f64::from(*x == actual)).powi(2))
            .sum()
    }
    fn plan(&self) -> Option<&'static str> {
        self.ranked().filter(|&x| read(x) && self.prob(x) > 2. / 3.)
    }
}
fn read(x: &str) -> bool {
    matches!(x, "inspect" | "search")
}

fn metrics(events: &[&V], role: &str) -> V {
    let mut bins = [(0, 0, 0.); 5];
    let mut errors = [0.; 3];
    let (mut total, mut ranked, mut hits, mut outside) = (0, 0, 0, 0);
    let mut abstentions = json!({});
    for e in events {
        let c = &e["decision"];
        outside += usize::from(c["role"] == role);
        if c["key"][0] != role {
            continue;
        }
        total += 1;
        let hit = usize::from(c["top"] == c["actual"]);
        let confidence = f(&c["confidence"]);
        let bin = &mut bins[((confidence * 5.) as usize).min(4)];
        bin.0 += 1;
        bin.1 += hit;
        bin.2 += confidence;
        errors[0] += (f(&c["raw"]) - hit as f64).powi(2);
        errors[1] += (confidence - hit as f64).powi(2);
        errors[2] += f(&c["brier"]);
        if c["reason"] == "ranked" {
            ranked += 1;
            hits += hit
        } else {
            inc(&mut abstentions, s(&c["reason"]))
        }
    }
    let err = |i: usize| (total > 0).then(|| rounded(errors[i] / total as f64, 5));
    let reliability=bins.iter().enumerate().filter(|(_,b)|b.0>0).map(|(i,&(k,h,sum))|json!({"lower":i as f64/5.,"n":k,"accuracy":rate(h,k),"confidence":rounded(sum/k as f64,4)})).collect::<Vec<_>>();
    json!({"raw_top_brier":err(0),"adjusted_top_brier":err(1),"observed":total,"ranked":ranked,"accuracy":rate(hits,ranked),"coverage":rate(ranked,total),"abstentions":abstentions,"brier":err(2),"reliability":reliability,"outside_choices":outside})
}

#[derive(Default)]
struct Tables<'a> {
    model: Map<Key<'a>, Counts<'a>>,
    simple: Map<&'a str, Counts<'a>>,
    prior: Map<(&'a str, &'a str), Counts<'a>>,
    openings: Map<(&'a str, i64), Counts<'a>>,
    retries: Map<&'a str, (usize, usize)>,
}
impl<'a> Tables<'a> {
    fn resolve(&mut self, key: Key<'a>, actual: &'a str) {
        for t in [
            self.model.entry(key).or_default(),
            self.simple.entry(key.role).or_default(),
            self.prior.entry((key.role, key.signal)).or_default(),
        ] {
            *t.entry(actual).or_default() += 1.
        }
    }
    fn levels<'b>(&'b self, k: Key<'b>) -> [Option<&'b Counts<'b>>; 3] {
        [
            self.simple.get(k.role),
            self.prior.get(&(k.role, k.signal)),
            self.model.get(&k),
        ]
    }
    fn distribution(&self, k: Key) -> Forecast {
        Forecast::new(k, self.model.get(&k))
    }
    fn rollout(&self, key: Key) -> Vec<Vec<&'static str>> {
        let mut beam = vec![(1., vec![], key)];
        for _ in 0..3 {
            let mut branches = vec![];
            for (weight, path, state) in beam {
                let dist = self.distribution(state);
                if dist.ranked().is_none() {
                    continue;
                }
                for (action, p) in dist.probs {
                    if p < 0.1 || action == "check" && path.len() < 2 {
                        continue;
                    }
                    let mut next = path.clone();
                    next.push(action);
                    branches.push((weight * p, next, state.successor(action)));
                }
            }
            branches.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
            branches.truncate(3);
            beam = branches;
        }
        beam.into_iter().map(|(_, path, _)| path).collect()
    }
    fn common_read(&self, key: Key) -> Option<&'static str> {
        let mut dist = self.distribution(key);
        if dist.support < 5. || dist.ranked().is_some() {
            return None;
        }
        dist.probs.sort_by(|a, b| b.1.total_cmp(&a.1));
        if dist.probs[1].1 < 0.2 || dist.probs[1].1 == dist.probs[2].1 {
            return None;
        }
        let mut pick = None;
        for &(goal, _) in &dist.probs[..2] {
            let state = Key {
                role: "interaction",
                goal,
                signal: goal,
                mask: key.mask,
                feedback: "none",
                need: 0,
            };
            let a = Forecast::new(state, self.openings.get(&(goal, key.mask))).ranked()?;
            if !read(a) || pick.is_some_and(|p| p != a) {
                return None;
            }
            pick = Some(a);
        }
        pick
    }
}

fn failed(k: Key) -> bool {
    k.role == "agent" && k.signal == "check" && k.feedback == "failed"
}
fn retry<'a>(seq: &Series<'a>, i: usize) -> Option<(&'a str, Option<bool>)> {
    let e = seq.events[i];
    let prev = seq.prior(i, 1).next()?;
    if prev["action"] != "check"
        || prev["outcome"] != "failed"
        || !profile(&prev["profile"])
        || n(&e["at"]) - n(&prev["at"]) != n(&e["decision"]["seconds"])
    {
        return None;
    }
    let repeated = if e["action"] != "check" {
        Some(false)
    } else if prev["profile"] == e["profile"] && matches!(s(&e["outcome"]), "passed" | "failed") {
        Some(e["outcome"] == "failed")
    } else {
        None
    };
    Some((s(&prev["profile"]), repeated))
}
fn score_retry(seq: &Series, i: usize, tables: &Tables, risk: &mut V) {
    let Some((p, label)) = retry(seq, i) else {
        inc(risk, "unknown");
        return;
    };
    let (total, failures) = tables.retries.get(p).copied().unwrap_or_default();
    let warn = total >= 5 && failures > total / 2;
    let Some(repeated) = label else {
        inc(risk, "unknown");
        add(risk, "ungraded_flags", warn.into());
        return;
    };
    inc(risk, if warn { "flagged" } else { "silent" });
    add(risk, "repeat_failures", repeated.into());
    add(risk, "false_alarms", (warn && !repeated).into());
    add(risk, "missed", (!warn && repeated).into());
}

fn holdout(seq: &Series) -> V {
    let events = seq
        .events
        .iter()
        .enumerate()
        .filter_map(|(i, e)| e.get("decision_v").map(|_| i))
        .collect::<Vec<_>>();
    let split = events.len() * 7 / 10;
    let at = |i: usize| n(&seq.events[i]["at"]);
    if events.windows(2).any(|p| at(p[0]) > at(p[1])) {
        return json!({"status":"clock_reversal"});
    }
    let cutoff = split.checked_sub(1).map(|j| at(events[j]));
    let mut train = Tables::default();
    let mut seen = Set::new();
    for &i in &events[..split] {
        let e = seq.events[i];
        seen.insert(session(e));
        let c = &e["decision"];
        let Some(k) = Key::parse(c) else { continue };
        let actual = s(&c["actual"]);
        train.resolve(k, actual);
        if k.role == "interaction" {
            *train
                .openings
                .entry((k.signal, k.mask))
                .or_default()
                .entry(actual)
                .or_default() += 1.
        } else if failed(k)
            && let Some((p, Some(repeated))) = retry(seq, i)
        {
            let pair = train.retries.entry(p).or_default();
            pair.0 += 1;
            pair.1 += usize::from(repeated);
        }
    }
    let mut sessions = Set::new();
    let mut starts = VecDeque::new();
    let mut opportunities = json!({});
    let mut pairs: Map<&str, Vec<[bool; 3]>> = Map::new();
    for &i in &events[split..] {
        let e = seq.events[i];
        let c = &e["decision"];
        let Some(k) = Key::parse(c) else { continue };
        if seen.contains(session(e))
            || cutoff.is_some_and(|t| {
                c["seconds"]
                    .as_i64()
                    .is_none_or(|delay| delay < 0 || at(i).saturating_sub(delay) <= t)
            })
        {
            continue;
        }
        sessions.insert(session(e));
        inc(&mut opportunities, k.role);
        let [frequency, prior, exact] = train.levels(k);
        if let Some(pick) = Forecast::new(k, exact).ranked() {
            let actual = s(&c["actual"]);
            pairs.entry(k.role).or_default().push([
                pick == actual,
                Forecast::new(k, frequency).top() == actual,
                Forecast::new(k, prior).top() == actual,
            ]);
        }
        if k.role == "interaction" {
            starts.push_back((i, k));
            if starts.len() > 256 {
                starts.pop_front();
            }
        }
    }
    let mut roles = json!({});
    for role in ROLES {
        let rows = pairs.entry(role).or_default();
        let half = rows.len() / 2;
        let acc = |part: &[[bool; 3]], j: usize| {
            rate(part.iter().filter(|row| row[j]).count(), part.len())
        };
        let drift = (half >= 20).then(|| {
            rounded(
                acc(&rows[half..], 0).unwrap_or_default()
                    - acc(&rows[..half], 0).unwrap_or_default(),
                4,
            )
        });
        roles[role] = json!({"opportunities":n(&opportunities[role]),"graded":rows.len(),"accuracy":acc(rows,0),"frequency":acc(rows,1),"previous_signal":acc(rows,2),"drift":drift});
    }
    let (mut complete, mut issued, mut hits) = (0, 0, 0);
    for (i, k) in starts {
        let e = seq.events[i];
        let line = std::iter::once(e).chain(seq.next(i, 2)).collect::<Vec<_>>();
        if line.len() != 3
            || n(&line[2]["at"]) - n(&e["at"]) + n(&e["decision"]["seconds"]) > 300
            || line
                .iter()
                .any(|x| !matches!(s(&x["origin"]), "tool" | "runner"))
        {
            continue;
        }
        complete += 1;
        let paths = train.rollout(k);
        issued += usize::from(!paths.is_empty());
        hits +=
            usize::from(paths.contains(&line.iter().map(|x| s(&x["action"])).collect::<Vec<_>>()));
    }
    json!({"sessions":sessions.len(),"roles":roles,"experiments":experiments(seq,&events,split,&seen,&train),"simulation":{"complete":complete,"issued":issued,"exact_hits":hits}})
}

pub(super) fn report(seq: &Series, replay: bool) -> V {
    let mut out = json!({"automatic_promotion":false,"request_author":"unknown"});
    for role in ROLES {
        out[role] = metrics(&seq.events, role)
    }
    if replay {
        out["holdout"] = holdout(seq)
    }
    out
}

type Ranking<'a> = Map<&'a str, Map<&'static str, Vec<(f64, bool)>>>;
fn matched(ranks: &Ranking, challenger: &str, control: &str) -> V {
    let mut out = json!({});
    for (&role, groups) in ranks {
        let (Some(a), Some(b)) = (groups.get(challenger), groups.get(control)) else {
            continue;
        };
        let budget = a.len().min(b.len());
        if budget == 0 {
            continue;
        }
        out[role] = json!({"budget":budget});
        for name in [challenger, control] {
            out[role][name] = json!(groups[name][..budget].iter().filter(|x| x.1).count())
        }
    }
    out
}
fn tally(bucket: &mut V, pick: Option<&str>, actual: &str) {
    inc(bucket, "cases");
    inc(
        bucket,
        if pick.is_none() {
            "silent"
        } else if pick == Some(actual) {
            "correct"
        } else {
            "wrong"
        },
    )
}
fn compare_reads(out: &mut V, seq: &Series, i: usize, k: Key, train: &Tables, dist: &Forecast) {
    if dist.support < 5. {
        return;
    }
    let mut mass = [dist.prob("inspect"), dist.prob("search")];
    for (j, x) in ["inspect", "search"].into_iter().enumerate() {
        let future = train.distribution(k.successor(x));
        if let Some(y) = future.ranked().filter(|&y| read(y) && x != y) {
            mass[1 - j] += dist.prob(x) * future.prob(y)
        }
    }
    let best = usize::from(mass[0] < mass[1]);
    let second =
        (mass[0] != mass[1] && mass[best] > 2. / 3.).then_some(["inspect", "search"][best]);
    let e = seq.events[i];
    let c = &e["decision"];
    let actual = s(&c["actual"]);
    for (name, pick) in [("one", dist.plan()), ("two", second)] {
        let bucket = &mut out[name];
        let Some(pick) = pick else {
            inc(bucket, "idle");
            continue;
        };
        inc(bucket, "issued");
        let mut lead = n(&c["seconds"]);
        let mut target = actual;
        if actual != pick && read(actual) {
            let Some(next) = seq.next(i, 1).next().filter(|x| {
                Key::parse(&x["decision"]) == Some(k.successor(actual))
                    && n(&x["at"]) - n(&e["at"]) == n(&x["decision"]["seconds"])
            }) else {
                inc(bucket, "ungraded");
                continue;
            };
            lead += n(&next["decision"]["seconds"]);
            target = s(&next["decision"]["actual"]);
        }
        if target != pick || lead > 300 {
            inc(bucket, "wasted")
        } else if lead < 5 {
            inc(bucket, "late")
        } else {
            inc(bucket, "matched");
            add(bucket, "lead_seconds", lead)
        }
    }
}

fn experiments(
    seq: &Series,
    events: &[usize],
    split: usize,
    seen: &Set<&str>,
    train: &Tables,
) -> V {
    if split == 0 || split >= events.len() {
        return json!({"status":"insufficient"});
    }
    let at = |i: usize| n(&seq.events[i]["at"]);
    if events.windows(2).any(|x| at(x[0]) > at(x[1])) {
        return json!({"status":"clock_reversal"});
    }
    let cutoff = at(events[split - 1]);
    let mut pending = events
        .iter()
        .enumerate()
        .skip(split)
        .filter_map(|(index, &i)| {
            let e = seq.events[i];
            (!seen.contains(session(e)) && e["decision"].get("key").is_some())
                .then(|| (at(i) - n(&e["decision"]["seconds"]), index))
        })
        .collect::<Vec<_>>();
    pending.sort_unstable();
    let mut trial = Tables::default();
    let mut recent: Map<Key, VecDeque<&str>> = Map::new();
    let mut errors: Map<&str, Counts> = Map::new();
    let mut weights: Map<&str, f64> = Map::new();
    let mut losses: Map<usize, (f64, f64)> = Map::new();
    let mut ranked = Ranking::new();
    let mut out = json!({"matched_correct":{},"comparisons":{},"incremental":{},"brier":{},"correct_lead_seconds":{},"preparation":{},"lookahead":{},"policies":{},"timing":{},"shared_read":{},"repeat_failure":{}});
    let (mut cursor, mut excluded) = (0, 0);
    for &(issued, index) in &pending {
        if issued <= cutoff {
            excluded += 1;
            continue;
        }
        // A slow answer may resolve after another session. The online challenger
        // sees only observations resolved strictly before this forecast was issued.
        while cursor < index && at(events[cursor]) < issued {
            let c = &seq.events[events[cursor]]["decision"];
            if let Some(k) = Key::parse(c) {
                let actual = s(&c["actual"]);
                trial.resolve(k, actual);
                let queue = recent.entry(k).or_default();
                queue.push_back(actual);
                if queue.len() > 12 {
                    queue.pop_front();
                }
                if let Some((a, b)) = losses.remove(&cursor) {
                    let w = weights.entry(k.role).or_insert(0.5);
                    let left = *w * (-a).exp();
                    let right = (1. - *w) * (-b).exp();
                    *w = 0.95 * left / (left + right) + 0.025;
                }
            }
            cursor += 1;
        }
        let i = events[index];
        let e = seq.events[i];
        let c = &e["decision"];
        let Some(k) = Key::parse(c) else { continue };
        let role = k.role;
        let actual = s(&c["actual"]);
        let delay = n(&c["seconds"]);
        let [frequency, prior, frozen] = train.levels(k);
        let mut local = Counts::new();
        for &x in recent.get(&k).into_iter().flatten() {
            *local.entry(x).or_default() += 1.
        }
        let frozen = Forecast::new(k, frozen);
        let local = Forecast::new(k, Some(&local));
        let exact = trial.distribution(k);
        let w = weights.get(role).copied().unwrap_or(0.5);
        let mut adaptive = frozen.clone();
        adaptive.support = exact.support;
        for (x, p) in &mut adaptive.probs {
            *p = w * *p + (1. - w) * local.prob(x)
        }
        let hierarchy = Forecast::smooth(k, &trial.levels(k), 4.);
        losses.insert(index, (frozen.error(actual), local.error(actual)));
        let forecasts = [
            ("frequency", Forecast::new(k, frequency)),
            ("previous", Forecast::new(k, prior)),
            ("frozen", frozen),
            ("exact", exact),
            ("recent", local),
            ("adaptive", adaptive),
            ("hierarchical", hierarchy),
        ];
        let bucket = errors.entry(role).or_default();
        *bucket.entry("cases").or_default() += 1.;
        let mut picks = Map::new();
        for (name, dist) in &forecasts {
            let pick = dist.ranked();
            if let Some(x) = pick {
                ranked
                    .entry(role)
                    .or_default()
                    .entry(name)
                    .or_default()
                    .push((dist.prob(x), x == actual))
            }
            picks.insert(*name, pick);
            *bucket.entry(name).or_default() += dist.error(actual);
            if role != "request"
                && matches!(*name, "frozen" | "exact" | "hierarchical" | "adaptive")
            {
                let prep = &mut out["preparation"][*name];
                if let Some(x) = dist.plan() {
                    inc(prep, "issued");
                    inc(
                        prep,
                        if delay < 5 {
                            "late"
                        } else if x == actual {
                            "matched"
                        } else {
                            "wasted"
                        },
                    )
                } else {
                    inc(prep, "idle")
                }
            }
        }
        if let Some(v) = c.get("brier") {
            *bucket.entry("recorded").or_default() += f(v);
            *bucket.entry("observed").or_default() += 1.
        }
        let recorded = (c["reason"] == "ranked").then(|| s(&c["top"]));
        if let Some(x) = recorded {
            ranked
                .entry(role)
                .or_default()
                .entry("recorded")
                .or_default()
                .push((f(&c["confidence"]), x == actual))
        }
        picks.insert("recorded", recorded);
        picks.insert(
            "guarded",
            recorded.filter(|&x| picks["recent"].is_none_or(|p| p == x)),
        );
        for (name, pick) in picks {
            tally(&mut out["policies"][role][name], pick, actual);
            if pick == Some(actual) {
                add(&mut out["correct_lead_seconds"][role], name, delay)
            }
        }
        if role == "request" {
            if let Some(x) = train.common_read(k) {
                let shared = &mut out["shared_read"];
                inc(shared, "issued");
                if let Some(next) = seq.next(i, 1).next()
                    && let Some(key) = Key::parse(&next["decision"])
                    && key.role == "interaction"
                    && key.signal == actual
                    && key.mask == k.mask
                    && n(&next["at"]) - at(i) == n(&next["decision"]["seconds"])
                {
                    tally(shared, Some(x), s(&next["decision"]["actual"]))
                }
            }
            continue;
        }
        compare_reads(&mut out["lookahead"], seq, i, k, train, &forecasts[2].1);
        let phase = if role == "interaction" {
            "opening"
        } else if failed(k) {
            "after_failure"
        } else {
            "other"
        };
        let timing = &mut out["timing"][phase];
        tally(timing, recorded, actual);
        if recorded == Some(actual) {
            add(timing, "lead_seconds", delay)
        }
        if failed(k) {
            score_retry(seq, i, train, &mut out["repeat_failure"])
        }
    }
    for (role, totals) in errors {
        let cases = totals["cases"];
        for (&name, total) in &totals {
            if matches!(name, "cases" | "observed")
                || name == "recorded" && totals.get("observed") != Some(&cases)
            {
                continue;
            }
            out["brier"][role][name] = json!(rounded(total / cases, 6));
        }
    }
    for group in ranked.values_mut() {
        for values in group.values_mut() {
            values.sort_by(|a, b| b.0.total_cmp(&a.0))
        }
    }
    out["status"] = json!(if excluded < pending.len() {
        "shadow"
    } else {
        "insufficient"
    });
    out["excluded_overlap"] = json!(excluded);
    out["matched_correct"] = matched(&ranked, "recent", "recorded");
    for name in [
        "hierarchical",
        "adaptive",
        "exact",
        "frozen",
        "frequency",
        "previous",
    ] {
        out["comparisons"][name] = matched(&ranked, name, "recorded")
    }
    out["incremental"]["pooling"] = matched(&ranked, "hierarchical", "exact");
    out["incremental"]["weighting"] = matched(&ranked, "adaptive", "recent");
    out
}
