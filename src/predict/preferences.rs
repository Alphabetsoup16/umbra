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
    sessions: BTreeMap<String, Option<usize>>,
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
    fn observe(&mut self, session: &str, choice: usize) {
        if let Some(prior) = self.sessions.get_mut(session) {
            if prior.is_some() && *prior != Some(choice) {
                self.votes[1 - choice] -= 1;
                *prior = None;
                self.conflicts += 1;
                self.last = None;
                self.streak = 0;
            }
            return;
        }
        // Score the first comparison once, before incorporating it. Later disagreement
        // cannot retroactively remove an error or cast another vote.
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
        self.sessions.insert(session.to_owned(), Some(choice));
    }
}

#[derive(Default)]
pub struct Comparisons([History; PAIRS.len()]);

impl Comparisons {
    pub fn record(&mut self, event: &Value) {
        if event["origin"] != "request" || event["assigned"] != true || event["linked"] == true {
            return;
        }
        let Some(session) = event["session"].as_str().filter(|id| !id.is_empty()) else {
            return;
        };
        let Some(choice) = event["comparison"].as_str() else {
            return;
        };
        for (pair, history) in PAIRS.iter().zip(&mut self.0) {
            if let Some(index) = pair.iter().position(|label| *label == choice) {
                history.observe(session, index);
                return;
            }
        }
    }

    pub fn report(self, result: &mut Value) {
        for (pair, h) in PAIRS.into_iter().zip(self.0) {
            if h.sessions.is_empty() {
                continue;
            }
            let candidate = h.last.filter(|_| h.streak >= 3).map(|i| pair[i]);
            result["request_comparisons"][pair[0]] = json!({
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
