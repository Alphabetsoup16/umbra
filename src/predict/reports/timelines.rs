//! Blind calibration and trajectory diagnostics. Incomplete windows are censored.
use super::*;

fn overlap(choice: &V, actual: &V) -> bool {
    if choice.is_null() {
        return false;
    }
    if choice.is_array() {
        return list(choice).iter().any(|v| overlap(v, actual));
    }
    if actual.is_array() {
        return list(actual).contains(choice);
    }
    choice == actual
}

// Shadow only. Score the same cases as the recorded model. A result becomes
// usable only after its resolving event, even when several sessions overlap.
#[derive(Default)]
struct Selector {
    recent: std::collections::VecDeque<[i32; 3]>,
    wins: [i32; 3],
    choices: [usize; 3],
    hits: usize,
}
impl Selector {
    fn settle(&mut self, row: [i32; 3]) {
        self.recent.push_back(row);
        let expired = if self.recent.len() > 128 {
            self.recent.pop_front().unwrap_or_default()
        } else {
            [0; 3]
        };
        for i in 0..3 {
            self.wins[i] += row[i] - expired[i];
        }
    }
    fn choose(&mut self, available: [bool; 3], outcomes: [i32; 3]) {
        // Ties stay with the simple rule. A small lead on a short prefix
        // isn't enough evidence to switch to the personalized forecast.
        let best = if available[2] && (!available[1] || self.wins[2] > self.wins[1]) {
            2
        } else {
            1
        };
        let use_model = !available[best]
            || (self.recent.len() >= 20
                && self.wins[0] - self.wins[best] >= 3.max((self.recent.len() as i32 + 19) / 20));
        let index = if use_model { 0 } else { best };
        self.choices[index] += 1;
        self.hits += outcomes[index] as usize;
    }
    fn result(&self, labels: &[&str], best: f64) -> V {
        let total = self.choices.iter().sum::<usize>();
        let mut uses = json!({"model":self.choices[0]});
        for (i, label) in labels.iter().enumerate() {
            uses[*label] = json!(self.choices[i + 1]);
        }
        json!({"graded":total,"hits":self.hits,"accuracy":rate(self.hits,total),
          "lift":(total>0).then(||rounded(self.hits as f64/total as f64-best,4)),"choices":uses})
    }
}

pub(super) fn score(
    seq: &Series,
    name: &str,
    steps: usize,
    seconds: i64,
    target: f64,
    policy: &str,
) -> V {
    let labels: &[&str] = match name {
        "file" => &["last", "structural"],
        "profile" => &["last"],
        _ => &["repeat", "common"],
    };
    let (mut issued, mut cases, mut evaluated) = (0, 0, 0);
    let mut leads = vec![];
    let mut hits = [0; 3];
    let mut sessions = Map::new();
    let shadow = policy == "forecast";
    let ordered = shadow
        && seq
            .events
            .windows(2)
            .all(|w| n(&w[0]["at"]) <= n(&w[1]["at"]));
    let mut selector = Selector::default();
    let mut pending = Map::<usize, Vec<[i32; 3]>>::new();
    let mut cursor = 0;
    let mut frequency = Map::new();
    let mut common = &V::Null;
    let mut last = Map::new();
    for (i, &e) in seq.events.iter().enumerate() {
        if ordered {
            while cursor < i && n(&seq.events[cursor]["at"]) < n(&e["at"]) {
                if let Some(rows) = pending.remove(&cursor) {
                    for row in rows {
                        selector.settle(row);
                    }
                }
                cursor += 1;
            }
        }
        let (line, pos) = seq.loc[i];
        let action = &e["action"];
        let count = frequency
            .entry(s(action))
            .or_insert((0usize, std::cmp::Reverse(i)));
        count.0 += 1;
        if common.is_null() || frequency[s(action)] > frequency[s(common)] {
            common = action
        }
        if name == "file" && !list(&e["edits"]).is_empty() {
            last.insert(line, &e["edits"]);
        }
        if name == "profile" && action == "check" && profile(&e["profile"]) {
            last.insert(line, &e["profile"]);
        }
        let pick = &e[policy][name];
        let has_pick =
            !pick.is_null() && pick != "" && (!pick.is_array() || !list(pick).is_empty());
        issued += usize::from(has_pick);
        let mut window = Vec::with_capacity(steps);
        let mut resolved = i;
        for (offset, other) in seq.next(i, steps).enumerate() {
            resolved = seq.lines[line][pos + offset + 1];
            let age = n(&other["at"]) - n(&e["at"]);
            if matches!(name, "file" | "profile") {
                if !(0..=seconds).contains(&age) {
                    break;
                }
                if name == "file" && !list(&other["edits"]).is_empty() {
                    window.push((&other["edits"], age));
                    break;
                }
                if name == "profile" && other["action"] == "check" && profile(&other["profile"]) {
                    window.push((&other["profile"], age));
                    break;
                }
            } else {
                window.push((&other["action"], age))
            }
        }
        if window.is_empty()
            || (!matches!(name, "file" | "profile")
                && (window.len() != steps || !(0..=seconds).contains(&window[steps - 1].1)))
        {
            continue;
        }
        cases += 1;
        if !has_pick {
            continue;
        }
        evaluated += 1;
        let (total, group) = sessions.entry(session(e)).or_insert((0usize, [0i64; 3]));
        *total += 1;
        let mut row = [0; 3];
        let mut available = [false; 3];
        for (j, label) in std::iter::once("model")
            .chain(labels.iter().copied())
            .enumerate()
        {
            let choice = match label {
                "model" => pick,
                "last" => last.get(&line).copied().unwrap_or(&V::Null),
                "structural" => &e["refs"],
                "repeat" => action,
                _ => common,
            };
            available[j] = !choice.is_null()
                && choice != ""
                && (!choice.is_array() || !list(choice).is_empty());
            if let Some((_, age)) = window.iter().find(|(actual, _)| {
                if label == "last" && name == "file" {
                    list(choice)
                        .iter()
                        .take(3)
                        .any(|item| overlap(item, actual))
                } else {
                    overlap(choice, actual)
                }
            }) {
                row[j] = 1;
                hits[j] += 1;
                group[j] += 1;
                if j == 0 {
                    leads.push(*age)
                }
            }
        }
        if ordered {
            selector.choose(available, row);
            pending.entry(resolved).or_default().push(row);
        }
    }
    let mut baseline = json!({});
    let mut lower = json!({});
    let mut estimates = [0.; 3];
    let mut best = 0.0f64;
    let groups = sessions.len();
    for (j, label) in std::iter::once("accuracy")
        .chain(labels.iter().copied())
        .enumerate()
    {
        if j > 0 && evaluated > 0 {
            baseline[label] = json!(rate(hits[j], evaluated));
            best = best.max(hits[j] as f64 / evaluated as f64)
        }
        if groups >= 2 {
            let values = sessions
                .values()
                .map(|(k, x)| (x[0] - if j == 0 { 0 } else { x[j] }) as f64 / *k as f64)
                .collect::<Vec<_>>();
            let avg = values.iter().sum::<f64>() / groups as f64;
            let se = (values.iter().map(|v| (v - avg).powi(2)).sum::<f64>()
                / ((groups - 1) * groups) as f64)
                .sqrt();
            estimates[j] = avg - 2. * se;
            lower[label] = json!(rounded(estimates[j], 4));
        }
    }
    let coverage = evaluated as f64 / cases.max(1) as f64;
    let accuracy = hits[0] as f64 / evaluated.max(1) as f64;
    let lead = median(leads);
    let mut missing = vec![];
    for (flag, label) in [
        (seq.events.len() < MIN_EVENTS, "events"),
        (evaluated < MIN_CASES, "scored"),
        (groups < MIN_SESSIONS, "sessions"),
        (coverage < 0.2, "coverage"),
        (accuracy < target || estimates[0] < target, "accuracy"),
        (
            accuracy <= best || estimates[1..=labels.len()].iter().any(|&x| x <= 0.),
            "baseline",
        ),
        (f(&lead) <= 0., "lead_time"),
    ] {
        if flag {
            missing.push(label)
        }
    }
    let mut report = json!({"issued":issued,"opportunities":cases,"evaluated":evaluated,"hits":hits[0],"sessions":groups,"coverage":rounded(coverage,4),"accuracy":rate(hits[0],evaluated),"median_lead_seconds":lead,"baseline":baseline,"lift":(evaluated>0).then(||rounded(accuracy-best,4)),"session_lower_estimates":lower,"minimum_accuracy":target,"state":if missing.is_empty(){"review_candidate"}else{"collecting"},"missing":missing});
    if shadow {
        report["selector"] = if ordered {
            selector.result(labels, best)
        } else {
            json!({"status":"clock_reversal"})
        };
    }
    report
}

pub(super) fn intent(events: &[&V]) -> V {
    let mut gates = json!({});
    let mut peers = json!({});
    let mut leads = vec![];
    let (mut total, mut known, mut graded, mut redirects, mut baseline, mut personalized) =
        (0, 0, 0, 0, 0, 0);
    let (mut wins, mut losses, mut both, mut neither) = (0usize, 0usize, 0usize, 0usize);
    for c in events
        .iter()
        .filter_map(|e| e.get("follow").filter(|c| c.is_object()))
    {
        total += 1;
        inc(&mut gates, s(&c["gate"]));
        for p in list(&c["peers"]) {
            inc(&mut peers, s(p))
        }
        if n(&c["redirect"]) != 0 {
            redirects += 1;
            continue;
        }
        if s(&c["actual"]).is_empty() {
            continue;
        }
        known += 1;
        if s(&c["pick"]).is_empty() {
            continue;
        }
        graded += 1;
        // A missing control is unpaired, never a win for the candidate.
        if !s(&c["baseline"]).is_empty() {
            match (c["pick"] == c["actual"], c["baseline"] == c["actual"]) {
                (true, false) => wins += 1,
                (false, true) => losses += 1,
                (true, true) => both += 1,
                (false, false) => neither += 1,
            }
        }
        baseline += usize::from(c["baseline"] == c["actual"]);
        personalized += usize::from(c["baseline"] != c["pick"]);
        if c["pick"] == c["actual"] {
            leads.push(n(&c["delay"]))
        }
    }
    let paired = wins + losses + both + neither;
    json!({
        "followups":total, "recognized":known, "graded":graded,
        "hits":leads.len(), "redirects":redirects, "coverage":rate(graded,known),
        "accuracy":rate(leads.len(),graded), "baseline_hits":baseline,
        "personalized":personalized, "median_lead_seconds":median(leads),
        "gates":gates, "peer_signals":peers, "usefulness":"unmeasured",
        "automatic_promotion":false,
        "paired":{
            "scored":paired, "unpaired":graded-paired,
            "wins":wins, "losses":losses, "both_correct":both, "both_wrong":neither,
            "accuracy":rate(wins+both,paired), "baseline_accuracy":rate(losses+both,paired)
        }
    })
}

#[test]
fn paired_intent_requires_two_predictions_and_a_known_result() {
    let row = |pick, baseline, actual, redirect| {
        json!({"follow":{
            "pick":pick, "baseline":baseline, "actual":actual, "redirect":redirect
        }})
    };
    let data = [
        row("a", "b", "a", 0),
        row("b", "a", "a", 0),
        row("a", "a", "a", 0),
        row("b", "c", "a", 0),
        row("a", "", "a", 0),
        row("", "a", "a", 0),
        row("a", "b", "", 0),
        row("a", "b", "a", 1),
    ];
    let report = intent(&data.iter().collect::<Vec<_>>());
    assert_eq!(report["graded"], 5);
    assert_eq!(report["recognized"], 6);
    assert_eq!(report["hits"], 3);
    assert_eq!(
        report["paired"],
        json!({"scored":4,"unpaired":1,"wins":1,"losses":1,
        "both_correct":1,"both_wrong":1,"accuracy":0.5,"baseline_accuracy":0.5})
    );
    assert_eq!(report["automatic_promotion"], false);
    assert!(intent(&[&data[4]])["paired"]["accuracy"].is_null());
}

pub(super) fn shadow(seq: &Series) -> V {
    let (mut issues, mut prepared, mut bytes, mut micros, mut matched) = (0, 0, 0, 0, 0);
    let (mut graded, mut cold, mut paired, mut alerts, mut timely, mut late, mut failures) =
        (0, 0, 0, 0, 0, 0, 0);
    let mut leads = vec![];
    let mut selected = json!({});
    let mut losses = [0.; 3];
    let strategies = ["base", "specific", "adaptive"];
    for (i, &e) in seq.events.iter().enumerate() {
        let r = &e["experiment"];
        if let Some(c) = r.get("prepared") {
            prepared += 1;
            bytes += n(&c[0]);
            micros += n(&c[1]);
        }
        issues += i64::from(r.get("issued").is_some());
        for (key, issued) in [("match", "prepared"), ("check", "issued")] {
            let Some(c) = r.get(key) else { continue };
            let steps = n(&c["steps"]) as usize;
            if steps == 0
                || seq.loc[i].1 < steps
                || seq
                    .prior(i, steps)
                    .next()
                    .is_none_or(|origin| origin["experiment"].get(issued).is_none())
            {
                continue;
            }
            if key == "match" {
                matched += 1;
                if c["hit"] == true {
                    leads.push(n(&c["delay"]))
                }
                continue;
            }
            graded += 1;
            if c["base"].is_null() {
                cold += 1;
                continue;
            }
            failures += n(&c["failed"]);
            if c["warn"] == true {
                alerts += 1;
                if n(&c["failed"]) != 0 {
                    if n(&c["delay"]) >= 5 {
                        timely += 1
                    } else {
                        late += 1
                    }
                }
            }
            if !c["specific"].is_null() {
                paired += 1;
                inc(&mut selected, s(&c["selected"]));
                for (j, policy) in strategies.iter().enumerate() {
                    let key = if *policy == "adaptive" {
                        s(&c["selected"])
                    } else {
                        policy
                    };
                    losses[j] += (f(&c[key]) - f(&c["failed"])).powi(2);
                }
            }
        }
    }
    let mut brier = json!({});
    for (i, key) in strategies.iter().enumerate() {
        brier[*key] = json!((paired > 0).then(|| rounded(losses[i] / paired as f64, 4)))
    }
    json!({"preparation":{"issued":prepared,"indexed_bytes":bytes,"indexing_us":micros,"matched":leads.len(),"different_target":matched-leads.len() as i64,"ungraded":prepared-matched,"median_lead_seconds":median(leads),"tokens_saved":null,"time_saved":null},
    "risk":{"issued":issues,"graded":graded,"cold":cold,"paired":paired,"selected":selected,"brier":brier},
    "simulation":{"required_lead_seconds":5,"alerts":alerts,"timely":timely,"late":late,"false_alarms":alerts-timely-late,"unwarned_failures":failures-late-timely,"sent":0,"prevented_failures":null}})
}

#[derive(Default)]
struct Top(Map<String, (usize, usize, V)>);
impl Top {
    fn bump(&mut self, key: String, sub: Option<&str>) {
        let rank = self.0.len();
        let (count, _, v) = self.0.entry(key).or_insert((0, rank, V::Null));
        *count += 1;
        if let Some(field) = sub {
            inc(v, field)
        } else {
            *v = json!(count)
        }
    }
    fn values(self) -> V {
        let mut entries = self.0.into_iter().collect::<Vec<_>>();
        entries.sort_by_key(|(_, (count, rank, _))| (std::cmp::Reverse(*count), *rank));
        V::from_iter(entries.into_iter().take(8).map(|(k, (_, _, v))| (k, v)))
    }
}

pub(super) fn outcomes(seq: &Series) -> V {
    let mut origins = json!({});
    let mut resets = json!({});
    let mut totals = json!({});
    let mut paths = Top::default();
    let mut before = Top::default();
    let mut last = Map::new();
    for (i, &e) in seq.events.iter().enumerate() {
        inc(&mut origins, s(&e["origin"]));
        let at = n(&e["at"]);
        let prev = last.insert(s(&e["sid"]), e);
        let boundary = s(&e["boundary"]);
        if !boundary.is_empty() {
            inc(&mut resets, boundary);
            if let Some(p) = prev.filter(|p| (0..=300).contains(&(at - n(&p["at"])))) {
                before.bump(format!("{} → {}", s(&p["action"]), boundary), None)
            }
        }
        if e["action"] != "check" {
            continue;
        }
        let outcome = s(&e["outcome"]);
        if !profile(&e["profile"]) || !matches!(outcome, "passed" | "failed") {
            inc(&mut totals, "inconclusive");
            continue;
        }
        let prior = seq
            .prior(i, 8)
            .filter(|p| (0..=300).contains(&(at - n(&p["at"]))))
            .collect::<Vec<_>>();
        let edit = prior.iter().rposition(|x| x["action"] == "edit");
        if edit.is_some_and(|j| prior[j]["profile"] != e["profile"]) {
            inc(&mut totals, "unmatched");
            continue;
        }
        inc(&mut totals, outcome);
        let path = prior[prior.len().saturating_sub(3)..]
            .iter()
            .map(|p| s(&p["action"]))
            .chain(["check"])
            .collect::<Vec<_>>()
            .join(" → ");
        paths.bump(format!("{} / {}", s(&e["profile"]), path), Some(outcome));
        if let Some(j) = prior.iter().rposition(|p| p["action"] == "check")
            && prior[j]["profile"] == e["profile"]
            && prior[j]["outcome"] == "failed"
            && edit.is_some_and(|k| k > j)
        {
            inc(&mut totals, "post_failure_edits_rechecked");
            if outcome == "passed" {
                inc(&mut totals, "recovered")
            }
        }
    }
    json!({"origins":origins,"resets":resets,"checks":totals,"before_redirect":before.values(),"paths":paths.values()})
}

fn signal(e: &V) -> &str {
    if s(&e["outcome"]).is_empty() {
        s(&e["action"])
    } else {
        s(&e["outcome"])
    }
}
#[derive(Default)]
struct PathScore {
    issued: usize,
    first: usize,
    leads: Vec<i64>,
}
pub(super) fn paths(seq: &Series, replay: bool) -> V {
    let mut policies = json!({});
    let mut cases = 0;
    let mut pooled: Map<&str, Map<Vec<&str>, (usize, usize)>> = Map::new();
    let mut counts: [PathScore; 4] = Default::default();
    for (i, &e) in seq.events.iter().enumerate() {
        let at = n(&e["at"]);
        if replay && seq.loc[i].1 >= 3 {
            let mut prior = seq.prior(i, 3);
            if let Some(prev) = prior
                .next()
                .filter(|p| (0..=300).contains(&(at - n(&p["at"]))))
            {
                let path = prior.chain([e]).map(|x| s(&x["action"])).collect();
                let group = pooled.entry(signal(prev)).or_default();
                let order = group.len();
                group.entry(path).or_insert((0, order)).0 += 1;
            }
        }
        let following = seq.next(i, 3).collect::<Vec<_>>();
        if following.len() != 3 {
            continue;
        }
        let delay = n(&following[2]["at"]) - at;
        if !(0..=300).contains(&delay) {
            continue;
        }
        cases += 1;
        let actual = following
            .iter()
            .map(|x| s(&x["action"]))
            .collect::<Vec<_>>();
        let repeat = json!([vec![s(&e["action"]); 3]]);
        let mut picks = vec![list(&e["branches"]), list(&repeat)];
        let mut pooled_picks = vec![];
        if replay {
            if let Some(group) = pooled.get(signal(e)) {
                let mut ranked = group.iter().collect::<Vec<_>>();
                ranked.sort_by_key(|(_, (count, order))| (std::cmp::Reverse(*count), *order));
                let omit = list(&e["omit"]);
                pooled_picks = ranked
                    .into_iter()
                    .take(32)
                    .filter(|(path, (support, _))| {
                        *support >= 2
                            && !path.iter().any(|a| {
                                omit.iter()
                                    .any(|x| x == a || (*a == "attempt" && x == "check"))
                            })
                    })
                    .take(3)
                    .map(|(path, _)| json!(path))
                    .collect();
            }
            picks.extend([list(&e["cold"]), &pooled_picks]);
        }
        let actual = json!(actual);
        for (bucket, options) in counts.iter_mut().zip(picks) {
            if let Some(first) = options.first() {
                bucket.issued += 1;
                bucket.first += usize::from(first == &actual);
                if options.contains(&actual) {
                    bucket.leads.push(delay)
                }
            }
        }
    }
    for (key, c) in ["recorded", "repeat", "cold", "ignore_goal"]
        .into_iter()
        .zip(counts)
        .take(if replay { 4 } else { 2 })
    {
        let hits = c.leads.len();
        policies[key] = json!({"evaluated":c.issued,"hits":hits,"coverage":rate(c.issued,cases),"top_one":rate(c.first,c.issued),"top_three":rate(hits,c.issued),"hits_per_opportunity":rate(hits,cases),"median_completion_seconds":median(c.leads)});
    }
    json!({"opportunities":cases,"policies":policies,"automatic_promotion":false})
}
