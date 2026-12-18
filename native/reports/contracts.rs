//! Test-only contracts. Independent expected values must not call the production
//! timeline, model, context encoder, probability normalizer or score helpers.
use super::*;

fn tool(at: i64, action: &str) -> V {
    json!({"assigned":true,"sid":"stream","session":"thread","origin":"tool",
        "action":action,"at":at,"forecast":{"next":"inspect"}})
}

#[test]
fn excluded_rows_censor_pairs_in_every_report() -> Result<()> {
    for (host, exposed, assigned, expected) in [
        ("codex", true, true, 1),
        ("codex", false, false, 1),
        ("hermes", true, true, 2),
    ] {
        let db = isolated_store()?;
        for at in 1..=4 {
            let mut e = tool(at, if at == 1 { "search" } else { "inspect" });
            let omitted = at == 2;
            e["assigned"] = json!(!omitted || assigned);
            db.execute(
                "INSERT INTO episodes VALUES(?,?,'debug',?,'',?,?,?)",
                params![
                    b"p",
                    if omitted { host } else { "codex" },
                    s(&e["action"]),
                    at,
                    json!({"v3":e}).to_string(),
                    omitted && exposed
                ],
            )?;
        }
        let before = db.total_changes();
        for view in ["--readiness", "--stats", "--replay"] {
            let r = report(&db, b"p", 10, view)?;
            assert_eq!(r["eligible_events"], 3);
            assert_eq!(r["automatic_promotion"], false);
            let c = &r["by_host"]["codex"];
            assert_eq!(
                c["capabilities"]["next"]["evaluated"], expected,
                "{view} {host}"
            );
            if view == "--replay" {
                assert_eq!(c["challengers"]["cases"], expected);
                assert_eq!(c["cold_replay"]["next"]["opportunities"], expected);
            }
        }
        assert_eq!(db.total_changes(), before);
    }
    Ok(())
}

// Deliberately slow oracle. For each issued forecast, replay every earlier
// resolved pair from scratch. No model cells, caches or shared scoring code.
const OPS: [&str; 5] = ["search", "inspect", "edit", "attempt", "check"];
type Dist = [f64; 5];
struct Example {
    resolved: usize,
    history: Vec<usize>,
    at: i64,
    actual: usize,
    gradient: Dist,
}
fn reference(history: &[usize], at: i64, examples: &[Example]) -> [Dist; 3] {
    let mut frequency = [0.; 5];
    let mut bayes = [0.2; 5];
    let mut logits = [0.; 5];
    for depth in 0..=history.len().min(3) {
        let suffix = &history[history.len() - depth..];
        let mut mass = 4.;
        let mut counts = bayes.map(|v| v * 4.);
        for row in examples.iter().filter(|x| x.history.ends_with(suffix)) {
            let decay = 0.5_f64.powf((at - row.at) as f64 / 172800.);
            counts[row.actual] += decay;
            mass += decay;
            for (logit, change) in logits.iter_mut().zip(row.gradient) {
                *logit += change * decay;
            }
        }
        bayes = counts.map(|v| v / mass);
        if depth == 0 {
            frequency = bayes;
        }
    }
    let total = logits.iter().map(|x| x.exp()).sum::<f64>();
    [frequency, bayes, logits.map(|v| v.exp() / total)]
}

fn check_scores(events: &[V], seed: u64) {
    let mut examples = Vec::new();
    let mut losses = [0.; 3];
    let mut repeats = 0;
    let mut hits = 0;
    let mut graded = 0;
    // Resolve in arrival order, using only outcomes known at issue time.
    for (i, row) in events.iter().enumerate() {
        let mut history = Vec::new();
        let mut at_index = i;
        while let Some(prev) = (0..at_index)
            .rev()
            .find(|&j| events[j]["sid"] == row["sid"])
        {
            let end = &events[at_index];
            let start = &events[prev];
            if end["reset"] == true
                || end["blind_break"] == true
                || end["session"] != start["session"]
                || end["at"].as_i64().unwrap() - start["at"].as_i64().unwrap() > 30
            {
                break;
            }
            history.push(prev);
            at_index = prev;
        }
        let Some(&issued) = history.first() else {
            continue;
        };
        let op = |j: usize| {
            OPS.iter()
                .position(|op| events[j]["action"] == *op)
                .unwrap()
        };
        let actual = op(i);
        repeats += usize::from(actual == op(issued));
        let when = events[issued]["at"].as_i64().unwrap();
        let context = history.into_iter().rev().map(op).collect::<Vec<_>>();
        let prior = examples.partition_point(|x: &Example| x.resolved <= issued);
        let estimates = reference(&context, when, &examples[..prior]);
        for (loss, dist) in losses.iter_mut().zip(estimates) {
            *loss += 1. - 2. * dist[actual] + dist.iter().map(|v| v * v).sum::<f64>();
        }
        let pick = &events[issued]["forecast"]["next"];
        graded += usize::from(!pick.is_null());
        hits += usize::from(pick == OPS[actual]);
        examples.push(Example {
            resolved: i,
            history: context,
            at: row["at"].as_i64().unwrap(),
            actual,
            gradient: std::array::from_fn(|k| 0.15 * (f64::from(k == actual) - estimates[2][k])),
        });
    }
    let seq = Series::new(events.iter().collect());
    let actual = challenger::run(&seq);
    let cases = examples.len();
    assert_eq!(actual["cases"], cases, "seed {seed}");
    assert_eq!(actual["repeat_hits"], repeats, "seed {seed}");
    assert_eq!(actual["matched"]["cases"], graded, "seed {seed}");
    assert_eq!(actual["matched"]["incumbent_hits"], hits, "seed {seed}");
    for (name, total) in ["frequency", "bayes", "linear"].into_iter().zip(losses) {
        let value = &actual[name]["brier"];
        if cases == 0 {
            assert!(value.is_null());
            continue;
        }
        let expected = total / cases as f64;
        assert!(
            (value.as_f64().unwrap() - expected).abs() < 1e-10,
            "{name} seed {seed}: {value} vs {expected}"
        );
    }
}

#[test]
fn interleaved_streams_match_the_reference() {
    for seed in 1..=32u64 {
        let mut state = seed;
        let mut draw = |bound: u64| {
            state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
            (state >> 32) % bound
        };
        let mut at = 1;
        let mut rows = vec![];
        for _ in 0..64 {
            at += match draw(32) {
                0 => 172800,
                1 => 31,
                2 => 30,
                3 => 0,
                _ => 1,
            };
            let mut row = tool(at, OPS[draw(5) as usize]);
            row["sid"] = json!(draw(3).to_string());
            row["session"] = json!(if draw(12) == 0 { "other" } else { "thread" });
            row["reset"] = json!(draw(15) == 0);
            row["blind_break"] = json!(draw(16) == 0);
            if draw(4) == 0 {
                row["forecast"] = V::Null
            }
            rows.push(row);
        }
        check_scores(&rows, seed);
    }
}

// Verify all public action horizons against a plain scan over the original
// observations, including records that disappear from the eligible sequence.
#[test]
fn missing_evidence_never_creates_a_shortcut() -> Result<()> {
    let db = isolated_store()?;
    let mut rows = vec![];
    for i in 0..96 {
        let mut row = tool(100 + i, if i % 3 == 0 { "search" } else { "inspect" });
        row["sid"] = json!(if i % 5 == 0 { "b" } else { "a" });
        row["reset"] = json!(i % 29 == 0);
        row["assigned"] = json!(i % 31 != 0);
        let hidden = i % 23 == 0;
        for name in ["immediate", "workflow", "session"] {
            row["forecast"][name] = json!("inspect");
        }
        if i % 7 == 0 {
            row["forecast"] = V::Null;
        }
        db.execute(
            "INSERT INTO episodes VALUES(?,'hermes','debug',?,'',?,?,?)",
            params![
                b"p",
                s(&row["action"]),
                100 + i,
                json!({"v3":row}).to_string(),
                hidden
            ],
        )?;
        rows.push((row, hidden));
    }
    let result = report(&db, b"p", 300, "--readiness")?;
    for (name, steps) in [
        ("immediate", 1),
        ("next", 1),
        ("workflow", 3),
        ("session", 8),
    ] {
        let (mut cases, mut graded, mut hits) = (0, 0, 0);
        for (i, (row, hidden)) in rows.iter().enumerate() {
            if *hidden || row["assigned"] != true {
                continue;
            }
            let mut count = 0;
            let mut hit = false;
            for (next, hidden) in &rows[i + 1..] {
                if *hidden || next["assigned"] != true {
                    break;
                }
                if next["sid"] != row["sid"] {
                    continue;
                }
                if next["reset"] == true
                    || (name == "immediate" && n(&next["at"]) - n(&row["at"]) > 5)
                {
                    break;
                }
                count += 1;
                hit |= next["action"] == row["forecast"][name];
                if count == steps {
                    cases += 1;
                    graded += usize::from(!row["forecast"][name].is_null());
                    hits += usize::from(hit);
                    break;
                }
            }
        }
        let score = &result["by_host"]["hermes"]["capabilities"][name];
        assert_eq!(score["opportunities"], cases, "{name}");
        assert_eq!(score["evaluated"], graded, "{name}");
        assert_eq!(score["hits"], hits, "{name}");
    }
    Ok(())
}

#[test]
fn perfect_repetition_never_buys_independent_support() {
    // Even an apparently perfect model must beat both baselines. Repeated
    // work in distinct streams of one conversation earns one session.
    let mut rows: Vec<_> = (0..1200)
        .map(|i| {
            let mut e = tool(i, "inspect");
            e["sid"] = json!((i % 24).to_string());
            e
        })
        .collect();
    for independent in [false, true] {
        if independent {
            for row in &mut rows {
                row["session"] = row["sid"].clone();
            }
        }
        let seq = Series::new(rows.iter().collect());
        let score = timelines::score(&seq, "next", 1, 30, 0.75, "forecast");
        assert_eq!(score["sessions"], if independent { 24 } else { 1 });
        assert_eq!(score["accuracy"], 1.0);
        assert_eq!(score["state"], "collecting");
        assert!(list(&score["missing"]).contains(&json!("baseline")));
        assert_eq!(
            list(&score["missing"]).contains(&json!("sessions")),
            !independent
        );
    }
}

#[test]
fn only_direct_comparisons_can_make_a_shadow_candidate() {
    for origin in ["request", "tool", "runner", "lifecycle"] {
        for linked in [false, true] {
            let mut events = vec![];
            for i in 0..6 {
                let mut row = tool(i, "inspect");
                row["session"] = json!(i.to_string());
                row["origin"] = json!(origin);
                row["linked"] = json!(linked);
                row["comparison"] = json!("small patches");
                events.push(row);
            }
            let summary = challenger::run(&Series::new(events.iter().collect()));
            let requests = &summary["intelligence"]["requests"];
            let candidate = &requests["request_comparisons"]["small patches"]["shadow_candidate"];
            assert_eq!(!candidate.is_null(), origin == "request" && !linked);
            assert_eq!(requests["approval"], "unmeasured");
            assert_eq!(summary["automatic_promotion"], false);
        }
    }
}

// Every registered challenger faces all possible endings to one fixed prefix.
// For Brier loss L(k) = 1 + ||p||² - 2 p[k], recover the implied forecast
// from the public scores. No test-only introspection into the model is needed.
#[test]
fn every_candidate_must_explain_all_endings_with_one_forecast() {
    for prefix in [0, 1, 2, 3, 4] {
        let mut rows: Vec<_> = (0..10)
            .map(|i| {
                let mut e = tool(i, OPS[(i as usize + prefix) % OPS.len()]);
                if i >= 7 {
                    e["session"] = json!("holdout");
                }
                // The final two rows are the only comparable held-out pair.
                e["reset"] = json!(i == 7 || i == 8);
                e
            })
            .collect();
        let mut scores = std::collections::BTreeMap::<String, Vec<(usize, f64)>>::new();
        for ending in OPS {
            rows[9]["action"] = json!(ending);
            let r = challenger::run(&Series::new(rows.iter().collect()));
            let audit = &r["intelligence"];
            assert_eq!(audit["automatic_promotion"], false);
            assert_eq!(audit["assistance"]["shadow"], true);
            assert_eq!(audit["assistance"]["intervention_value"], "unmeasured");
            let holdout = &audit["selection"]["all"];
            assert_eq!(holdout["cases"], 1);
            let policies = holdout["baselines"].as_object().unwrap();
            assert!(!policies.is_empty());
            for (name, score) in policies
                .iter()
                .map(|(k, v)| (k.as_str(), v))
                .chain([("selected", &holdout["selected"])])
            {
                scores.entry(name.into()).or_default().push((
                    score["hits"].as_u64().unwrap() as usize,
                    score["brier"].as_f64().unwrap(),
                ));
            }
        }
        for (name, results) in scores {
            assert_eq!(results.len(), OPS.len(), "{name}");
            assert_eq!(results.iter().map(|x| x.0).sum::<usize>(), 1, "{name}");
            let offset = (2. + results.iter().map(|x| x.1).sum::<f64>()) / OPS.len() as f64;
            let probabilities = results
                .iter()
                .map(|x| (offset - x.1) / 2.)
                .collect::<Vec<_>>();
            let norm = probabilities.iter().map(|x| x * x).sum::<f64>();
            assert!(
                (offset - 1. - norm).abs() < 1e-10,
                "{name} changed with the outcome"
            );
            let best = probabilities.iter().copied().fold(0., f64::max);
            for ((hit, _), p) in results.iter().zip(probabilities) {
                assert!((-1e-10..=1. + 1e-10).contains(&p), "{name}");
                assert!(*hit == 0 || best - p < 1e-10, "{name} hit outside top rank");
            }
        }
    }
}

#[test]
fn marked_test_work_cannot_target_the_personal_store() {
    use std::path::Path;
    let user = Path::new("/synthetic");
    let personal = user.join(".local/share/umbra");
    let excluded = crate::predict::excluded;
    for kind in ["labs", "benchmarks", "hermes-lab"] {
        let root = user.join("Repos/work").join(kind).join("sample");
        assert!(excluded(&personal, user, "shadow", &root));
        assert!(!excluded(&user.join("isolated"), user, "test", &root));
    }
    let project = user.join("Repos/work");
    assert!(excluded(&personal, user, "test", &project));
    assert!(!excluded(&personal, user, "shadow", &project));
}

#[test]
fn filtered_trajectories_and_clock_reversals_break_continuity() -> Result<()> {
    for (times, missing, expected) in [
        ([1, 2, 3, 4, 5], None, 2),
        ([1, 2, 3, 4, 5], Some(2), 0),
        ([1, 3, 2, 4, 5], None, 0),
    ] {
        let db = isolated_store()?;
        for (i, at) in times.into_iter().enumerate() {
            let mut e = tool(at, "inspect");
            if Some(i) != missing {
                e["branches"] = json!([]);
            }
            db.execute(
                "INSERT INTO episodes VALUES(?,'codex','debug','inspect','',?,?,0)",
                params![b"p", at, json!({"v3":e}).to_string()],
            )?;
        }
        let r = report(&db, b"p", 10, "--replay")?;
        let c = &r["by_host"]["codex"];
        assert_eq!(
            c["trajectories"]["opportunities"], expected,
            "{times:?} {missing:?}"
        );
        assert_eq!(
            c["capabilities"]["next"]["evaluated"],
            if times[1] > times[2] { 3 } else { 4 }
        );
    }
    Ok(())
}
