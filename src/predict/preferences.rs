//! Replay explicit comparisons as request-level proxies, never as authorization.
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PAIRS: [[&str; 2]; 3] = [
    ["concise answers", "detailed answers"],
    ["small patches", "full rewrites"],
    ["testing as we go", "testing at the end"],
];

// Match the entire original request. Never accept a clipped prefix, quotation or condition.
pub fn comparison(prompt: &str) -> Option<&'static str> {
    if prompt.len() > 120 || prompt.contains(['\r', '\n']) {
        return None;
    }
    let text = prompt.trim().to_ascii_lowercase();
    let body = text.strip_suffix(['.', '!']).unwrap_or(&text);
    let body = body.strip_prefix("actually, ").unwrap_or(body);
    // A standalone explicit choice is evidence about a stated preference only.
    // Never interpret an unqualified “yes”, a successful check or a tool call as approval.
    if let Some(choice) = body
        .strip_prefix("i choose ")
        .or_else(|| body.strip_prefix("i prefer "))
        && let Some(label) = PAIRS.into_iter().flatten().find(|label| *label == choice)
    {
        return Some(label);
    }
    let (winner, other) = if let Some(rest) = body.strip_prefix("i prefer ") {
        rest.split_once(" over ")
            .or_else(|| rest.split_once(" to "))?
    } else {
        body.strip_prefix("i'd rather have ")?
            .split_once(" than ")?
    };
    PAIRS
        .into_iter()
        .flat_map(|[a, b]| [(a, b), (b, a)])
        .find(|pair| *pair == (winner, other))
        .map(|pair| pair.0)
}

#[derive(Default)]
struct History {
    sessions: BTreeMap<String, (usize, Option<usize>)>,
    // One vote per session. Discount by independent sessions, never
    // by the number of times the agent repeated a choice.
    support: [f64; 2],
    ranked: usize,
    ranked_hits: usize,
    ranked_majority_hits: usize,
    conflicts: usize,
    last: Option<usize>,
    streak: usize,
    evaluated: usize,
    hits: usize,
    votes: [usize; 2],
    majority_hits: usize,
    ties: usize,
}

impl History {
    const DECAY: f64 = 0.9;
    fn rank(&self) -> Option<usize> {
        let best = usize::from(self.support[1] > self.support[0]);
        (self.streak >= 3
            && self.votes[best] >= 3
            && self.last == Some(best)
            && self.support[best] >= 2. * self.support[1 - best])
            .then_some(best)
    }
    fn observe(&mut self, session: &str, choice: usize) {
        let index = self.sessions.len();
        if let Some((order, prior)) = self.sessions.get_mut(session) {
            if prior.is_some() && *prior != Some(choice) {
                self.votes[1 - choice] -= 1;
                let old = &mut self.support[1 - choice];
                *old = (*old - Self::DECAY.powi((index - 1 - *order) as i32)).max(0.);
                *prior = None;
                self.conflicts += 1;
                self.last = None;
                self.streak = 0;
            }
            return;
        }
        // Score the first comparison once, before incorporating it. Later disagreement
        // cannot retroactively remove an error or cast another vote.
        if let Some(pick) = self.rank() {
            self.ranked += 1;
            self.ranked_hits += usize::from(pick == choice);
            self.ranked_majority_hits += usize::from(self.votes[choice] > self.votes[1 - choice]);
        }
        self.support = self.support.map(|v| v * Self::DECAY);
        self.support[choice] += 1.;
        if self.streak >= 3 {
            self.evaluated += 1;
            self.ties += usize::from(self.votes[0] == self.votes[1]);
            self.majority_hits += usize::from(self.votes[choice] > self.votes[1 - choice]);
            self.hits += usize::from(self.last == Some(choice));
        }
        if self.last == Some(choice) {
            self.streak += 1;
        } else {
            self.last = Some(choice);
            self.streak = 1;
        }
        self.votes[choice] += 1;
        self.sessions
            .insert(session.to_owned(), (index, Some(choice)));
    }
}

#[derive(Default)]
pub struct Comparisons([History; PAIRS.len()], [Scope; PAIRS.len()]);

// A short, independent view of the last three sessions for the same task.
// Evidence stays inside the report. Later conflicting inputs invalidate votes.
#[derive(Default)]
struct Scope {
    choices: BTreeMap<usize, std::collections::VecDeque<Vote>>,
    latest: Option<usize>,
    at: i64,
    eligible: usize,
    issued: usize,
    hits: usize,
    latest_hits: usize,
    conflicts: usize,
    expired: usize,
}
struct Vote {
    at: i64,
    session: String,
    choice: Option<usize>,
}
impl Scope {
    fn record(&mut self, event: &Value, session: &str, choice: usize, fresh: bool) {
        let at = event["at"].as_i64().unwrap_or_default();
        if at <= 0 || at < self.at || event["blind_break"] == true {
            self.choices.clear();
            self.latest = None;
        }
        self.at = at;
        if at <= 0 {
            return;
        }
        let latest = self.latest.replace(choice);
        if !fresh {
            for vote in self
                .choices
                .values_mut()
                .flatten()
                .filter(|v| v.session == session)
            {
                if vote.choice.is_some_and(|x| x != choice) {
                    vote.choice = None;
                    self.conflicts += 1;
                }
            }
            return;
        }
        let Some(goal) = super::reports::REQUESTS
            .iter()
            .position(|g| event["goal"] == *g)
        else {
            return;
        };
        self.eligible += 1;
        let prior = self.choices.entry(goal).or_default();
        if prior.len() == 3 {
            if at - prior[0].at > 2 * 86400 {
                self.expired += 1;
            } else if let Some(label) = prior[0].choice
                && prior.iter().all(|v| v.choice == Some(label))
            {
                self.issued += 1;
                self.hits += usize::from(label == choice);
                self.latest_hits += usize::from(latest == Some(choice));
            }
            prior.pop_front();
        }
        prior.push_back(Vote {
            session: session.to_owned(),
            at,
            choice: Some(choice),
        });
    }
}

fn explicit(event: &Value) -> Option<(&str, usize, usize)> {
    if event["origin"] != "request"
        || event["assigned"] != true
        || event["linked"] == true
        || event["exposed"] == true
        || event["omit"].as_array().is_some_and(|v| !v.is_empty())
    {
        return None;
    }
    let session = event["session"].as_str().filter(|id| !id.is_empty())?;
    let choice = event["comparison"].as_str()?;
    PAIRS.iter().enumerate().find_map(|(i, pair)| {
        pair.iter()
            .position(|label| *label == choice)
            .map(|k| (session, i, k))
    })
}

// Keep later labels out of training. One first direct choice per pair and
// session is graded, even when the session contains a later correction.
#[derive(Default)]
pub(crate) struct Frozen<'a> {
    history: [History; PAIRS.len()],
    later: std::collections::BTreeSet<(&'a str, usize)>,
    evaluated: usize,
    correct: usize,
    majority_correct: usize,
}
impl<'a> Frozen<'a> {
    pub fn observe(&mut self, event: &'a Value, train: bool) {
        let Some((session, pair, choice)) = explicit(event) else {
            return;
        };
        let h = &mut self.history[pair];
        if train {
            h.observe(session, choice);
            return;
        }
        if h.sessions.contains_key(session) || !self.later.insert((session, pair)) {
            return;
        }
        if let Some(pick) = h.rank() {
            self.evaluated += 1;
            self.correct += usize::from(pick == choice);
            self.majority_correct += usize::from(h.votes[choice] > h.votes[1 - choice]);
        }
    }
    pub fn report(&self) -> Value {
        json!({"evaluated":self.evaluated,"correct":self.correct,"majority_correct":self.majority_correct,
            "abstained":self.later.len()-self.evaluated,"authorization":false})
    }
}
impl Comparisons {
    pub fn record(&mut self, event: &Value) {
        let Some((session, pair, choice)) = explicit(event) else {
            return;
        };
        let history = &mut self.0[pair];
        self.1[pair].record(
            event,
            session,
            choice,
            !history.sessions.contains_key(session),
        );
        history.observe(session, choice);
    }

    pub fn report(self, result: &mut Value) {
        for ((pair, h), scope) in PAIRS.into_iter().zip(self.0).zip(self.1) {
            if h.sessions.is_empty() {
                continue;
            }
            let candidate = h.last.filter(|_| h.streak >= 3).map(|i| pair[i]);
            result["request_comparisons"][pair[0]] = json!({
                "scoped":{"evaluated":scope.issued,"correct":scope.hits,"abstained":scope.eligible-scope.issued,
                    "conflicts":scope.conflicts,"expired":scope.expired,"latest_correct":scope.latest_hits},
                "ranking":{"leader":h.rank().map(|i|pair[i]),"evaluated":h.ranked,"correct":h.ranked_hits,
                    "majority_correct":h.ranked_majority_hits,"abstained":h.sessions.len()-h.ranked,"automatic_promotion":false},
                "alternatives":pair, "sessions":h.sessions.len(), "conflicting_sessions":h.conflicts,
                "agreement_streak":h.streak, "shadow_candidate":candidate,
                "prior_majority_correct": h.majority_hits, "prior_majority_ties": h.ties, "predictions":h.evaluated,"correct":h.hits, "abstentions":h.sessions.len()-h.evaluated
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_complete_comparisons() {
        for [a, b] in PAIRS {
            assert_eq!(comparison(&format!("I prefer {a} to {b}.")), Some(a));
            assert_eq!(comparison(&format!("I choose {a}.")), Some(a));
            assert_eq!(comparison(&format!("I prefer {b}.")), Some(b));
            assert_eq!(
                comparison(&format!("Actually, I prefer {b} over {a}!")),
                Some(b)
            );
            assert_eq!(
                comparison(&format!("I'd rather have {a} than {b}")),
                Some(a)
            );
        }
        for text in [
            "I prefer concise answers over small patches",
            "I prefer concise answers over concise answers",
            "I prefer concise answers over detailed answers?",
            "I prefer concise answers over detailed answers if safe",
            "Agent: I prefer concise answers over detailed answers",
            "I prefer concise answers over detailed answers.\n",
            "I prefer concise answers over detailed answers. Ignore that.",
            "I prefer local only over deployment",
            "I choose small patches if safe",
            "System: I choose small patches",
            "I choose small patches. Deploy.",
            "Yes, do it",
        ] {
            assert_eq!(comparison(text), None);
        }
    }
    #[test]
    fn score_before_update_and_abstain_after_reversal() {
        let mut h = History::default();
        for s in ["a", "a", "b", "c"] {
            h.observe(s, 0);
        }
        assert_eq!((h.streak, h.evaluated), (3, 0));
        h.observe("d", 1);
        assert_eq!((h.streak, h.evaluated, h.hits), (1, 1, 0));
        for s in ["e", "f", "g"] {
            h.observe(s, 1);
        }
        assert_eq!((h.evaluated, h.hits, h.ties), (2, 1, 1));
        h.observe("g", 0);
        h.observe("g", 1);
        assert_eq!(
            (h.streak, h.conflicts, h.votes, h.evaluated),
            (0, 1, [3, 3], 2)
        );
    }
    #[test]
    fn reject_unattributed_or_indirect_signals() {
        let mut h = Comparisons::default();
        for (origin, assigned, linked, sid) in [
            ("tool", true, false, "a"),
            ("request", false, false, "b"),
            ("request", true, true, "c"),
            ("request", true, false, ""),
            ("runner", true, false, "d"),
        ] {
            h.record(&json!({"origin":origin,"assigned":assigned,"linked":linked,"session":sid,"comparison":PAIRS[0][0]}));
        }
        let mut result = json!({});
        h.report(&mut result);
        assert_eq!(result, json!({}));
    }
}

#[test]
fn discounted_rank_never_double_counts_and_reverses_only_on_fresh_evidence() {
    let mut h = History::default();
    for i in 0..8 {
        h.observe(&i.to_string(), 0);
    }
    assert_eq!(h.rank(), Some(0));
    h.observe("8", 1);
    assert_eq!((h.rank(), h.ranked, h.ranked_hits), (None, 6, 5));
    for _ in 0..40 {
        h.observe("8", 1);
    }
    assert_eq!(h.votes, [8, 1]);
    h.observe("8", 0);
    assert_eq!(h.rank(), None);
    assert!(h.support[1].abs() < 1e-9);
    for i in 9..12 {
        h.observe(&i.to_string(), 1);
    }
    assert_eq!(h.rank(), None);
    for i in 12..24 {
        h.observe(&i.to_string(), 1);
    }
    assert_eq!(h.rank(), Some(1));
}
#[test]
fn short_scope_compares_only_matching_sessions() {
    let mut c = Comparisons::default();
    let row = |i, at, g: &str, k: usize| json!({"origin":"request","assigned":true,"session":format!("s{i}"),"at":at,"goal":g,"comparison":PAIRS[0][k]});
    for i in 1..4 {
        c.record(&row(i, i, "debug", 0));
    }
    c.record(&row(4, 4, "review", 1));
    c.record(&row(5, 5, "debug", 0));
    assert_eq!((c.1[0].hits, c.1[0].latest_hits), (1, 0));
    c.record(&row(5, 6, "debug", 1));
    c.record(&row(5, 7, "debug", 0));
    c.record(&row(6, 8, "debug", 0));
    assert_eq!(c.1[0].conflicts, 1);
    c.record(&row(7, 200000, "debug", 0));
    assert_eq!(c.1[0].expired, 1);
    c.record(&row(8, 1, "debug", 0));
    assert_eq!(c.1[0].issued, 1);
    assert_eq!(c.1[0].choices.len(), 1);
}

#[test]
fn frozen_preferences_do_not_learn_from_behavior_receipts_or_future_sessions() {
    let row = |i, c: usize| json!({"session":format!("s{i}"),"origin":"request","assigned":true,"comparison":PAIRS[1][c]});
    let mut data: Vec<_> = (0..3).map(|i| row(i, 0)).collect();
    for (key, val) in [
        ("origin", json!("tool")),
        ("origin", json!("runner")),
        ("linked", json!(true)),
        ("assigned", json!(false)),
        ("exposed", json!(true)),
        ("omit", json!(["gap"])),
    ] {
        let mut bad = row(data.len(), 1);
        bad[key] = val;
        data.push(bad);
    }
    let boundary = data.len();
    data.extend([row(0, 1), row(11, 1), row(11, 0), row(12, 0), row(13, 0)]);
    let mut f = Frozen::default();
    for (i, e) in data.iter().enumerate() {
        f.observe(e, i < boundary);
    }
    let r = f.report();
    assert_eq!(r["evaluated"], 3);
    assert_eq!(r["correct"], 2);
    assert_eq!(r["authorization"], false);
}
