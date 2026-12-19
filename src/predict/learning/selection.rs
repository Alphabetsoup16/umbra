//! Blind, per-stream competition. Never authorize an operation or select a hint.
use super::*;

const WINDOW: usize = 16;
const POLICIES: [&str; 3] = ["model", "repeat", "common"];

fn phase(action: &str) -> Option<&'static str> {
    match action {
        "search" | "inspect" => Some("explore"),
        "edit" => Some("implement"),
        "check" => Some("verify"),
        _ => None,
    }
}

// Predict the next *different* stage. Repeated edits do not count as transitions.
// Unknown operations break the chain. A check is never inferred from a shell call.
fn transition(state: &mut V, action: &str, t: i64, scores: &mut V) {
    let Some(current) = phase(action) else {
        state["stage"] = V::Null;
        return;
    };
    let last = &state["stage"];
    if age(t, &last["at"], 300) {
        let from = s(&last["from"]);
        if from == current {
            return;
        }
        if !from.is_empty() {
            scores["stage"] = json!([last["pick"] == current, last["prior"] == current]);
            let from = from.to_owned();
            state["counts"][&from][current] =
                json!((n(&state["counts"][&from][current]) + 1).min(255));
        }
    }
    let (prior, other) = match current {
        "explore" => ("implement", "verify"),
        "implement" => ("verify", "explore"),
        _ => ("explore", "implement"),
    };
    let counts = &state["counts"][current];
    let pick = if n(&counts[other]) > n(&counts[prior]) {
        other
    } else {
        prior
    };
    state["stage"] = json!({"from":current,"at":t,"pick":pick,"prior":prior});
}

pub(super) fn advance(
    prior: &V,
    action: &str,
    t: i64,
    omit: &V,
    picks: &mut V,
    why: &mut V,
    scores: &mut V,
) -> V {
    if !TOOLS.contains(&action) {
        return V::Null;
    }
    let mut state = if prior.is_object() {
        prior.clone()
    } else {
        json!({})
    };
    state.as_object_mut().unwrap().remove("engine");
    transition(&mut state, action, t, scores);
    let old = state["trial"].take();
    if age(t, &old["at"], NEXT.2) {
        let mut results = Vec::with_capacity(3);
        for (i, name) in POLICIES.iter().enumerate() {
            let hit = old["picks"][i] == action;
            results.push(hit);
            let history = n(&state["wins"][*name]) as u16;
            state["wins"][*name] = json!((history << 1) | u16::from(hit));
        }
        scores["selection"] = json!([old["source"], results]);
    }
    state["recent"] = json!(append(&state["recent"], json!(action), WINDOW));
    let Some(raw) = picks["next"].as_str() else {
        return state;
    };
    if !arr(omit).is_empty() {
        return state;
    }
    let recent = arr(&state["recent"]);
    let common = TOOLS
        .iter()
        .copied()
        .max_by_key(|&op| (recent.iter().filter(|x| **x == op).count(), op == action))
        .unwrap_or(action);
    let options = [raw, action, common];
    // Switch only after comparable outcomes. Prefer the simple repeat rule on ties.
    let hits = |i: usize| (n(&state["wins"][POLICIES[i]]) as u16).count_ones();
    let winner = if !state["wins"].is_object() {
        0
    } else if hits(1) >= hits(2) && hits(1) >= hits(0) {
        1
    } else if hits(2) >= hits(0) {
        2
    } else {
        0
    };
    let pick = options[winner].to_owned();
    state["trial"] = json!({"at":t,"source":POLICIES[winner],"picks":options});
    if winner != 0 {
        why[&pick] = json!([if winner == 1 {
            "recent repeat baseline"
        } else {
            "recent common baseline"
        }]);
        picks["next"] = json!(pick);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selection_is_forward_only_and_respects_exclusions() {
        let mut st = V::Null;
        for t in 0..24 {
            let mut picks = json!({"next":"search"});
            let mut scores = json!({});
            st = advance(
                &st,
                "edit",
                t,
                &json!([]),
                &mut picks,
                &mut json!({}),
                &mut scores,
            );
            assert_eq!(picks["next"], if t == 0 { "search" } else { "edit" });
            if t == 1 {
                assert_eq!(scores["selection"], json!(["model", [false, true, true]]));
            }
        }
        assert_eq!(arr(&st["recent"]).len(), WINDOW);
        let mut picks = json!({"next":"search"});
        let mut scores = json!({});
        st = advance(
            &st,
            "edit",
            100,
            &json!(["edit"]),
            &mut picks,
            &mut json!({}),
            &mut scores,
        );
        assert_eq!(picks["next"], "search");
        assert!(st["trial"].is_null() && scores["selection"].is_null());
    }
    #[test]
    fn matches_an_independent_rolling_oracle() {
        for seed in 0..16 {
            let mut state = V::Null;
            let mut outcomes: Vec<[bool; 3]> = Vec::new();
            let mut inputs = Vec::new();
            let mut prior: Option<[&str; 3]> = None;
            for t in 0..96 {
                let action = TOOLS[(t * t + seed * t + t / 7) % TOOLS.len()];
                let model = TOOLS[(t + seed) % TOOLS.len()];
                if let Some([m, r, c]) = prior {
                    outcomes.push([action == m, action == r, action == c]);
                }
                inputs.push(action);
                let window = &inputs[inputs.len().saturating_sub(16)..];
                let common = TOOLS
                    .into_iter()
                    .max_by_key(|&op| (window.iter().filter(|x| **x == op).count(), op == action))
                    .unwrap();
                let wins = |i: usize| outcomes.iter().rev().take(16).filter(|row| row[i]).count();
                let best = if t == 0 {
                    0
                } else {
                    [0, 2, 1].into_iter().max_by_key(|&i| wins(i)).unwrap()
                };
                let options = [model, action, common];
                let mut picks = json!({"next":model});
                state = advance(
                    &state,
                    action,
                    t as i64,
                    &json!([]),
                    &mut picks,
                    &mut json!({}),
                    &mut json!({}),
                );
                assert_eq!(picks["next"], options[best], "seed {seed}, step {t}");
                prior = Some(options);
            }
        }
    }

    #[test]
    fn changing_work_can_displace_the_repeat_rule() {
        let mut state = V::Null;
        let mut hits = 0;
        for t in 0..48 {
            let (action, model) = if t < 20 {
                ("edit", "search")
            } else if t % 2 == 0 {
                ("inspect", "search")
            } else {
                ("search", "inspect")
            };
            let mut picks = json!({"next":model});
            let mut scores = json!({});
            state = advance(
                &state,
                action,
                t,
                &json!([]),
                &mut picks,
                &mut json!({}),
                &mut scores,
            );
            if t >= 36 {
                assert_eq!(picks["next"], model);
            }
            if t < 20 && scores["selection"][0] == "repeat" {
                hits += 1;
            }
        }
        assert_eq!(hits, 18);
        let mut abstain = json!({});
        advance(
            &state,
            "inspect",
            49,
            &json!([]),
            &mut abstain,
            &mut json!({}),
            &mut json!({}),
        );
        assert_eq!(abstain, json!({}));
    }

    #[test]
    fn stages_ignore_bursts_and_expire() {
        let mut st = json!({});
        for (i, op) in [
            "search", "inspect", "edit", "edit", "check", "attempt", "inspect",
        ]
        .iter()
        .enumerate()
        {
            let mut scores = json!({});
            transition(&mut st, op, i as i64, &mut scores);
            assert_eq!(scores["stage"].is_array(), matches!(i, 2 | 4));
        }
        let mut scores = json!({});
        transition(&mut st, "edit", 400, &mut scores);
        assert_eq!(scores, json!({}));
    }
}
