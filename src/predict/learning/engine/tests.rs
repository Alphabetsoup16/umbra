use super::*;
use crate::predict::reports::isolated_store;

fn sample(action: &str) -> Features {
    Features::encode(&json!([action]), "codex", "debug", "").unwrap()
}
#[test]
fn frozen_votes_can_be_graded_after_other_sessions_learn() {
    let mut m = Engine::default();
    let x = sample("edit");
    let trial = m.issue(x, [4, 2, 2], 1);
    assert_eq!(trial["pick"], 4);
    for i in 0..80 {
        let recent = m.issue(x, [2, 2, 2], i);
        m.settle(&recent, 2, i + 1).unwrap();
    }
    assert_eq!(m.issue(x, [4, 2, 2], 20)["pick"], 2);
    let score = m.settle(&trial, 4, 31).unwrap();
    assert_eq!(score[1], true);
    assert_eq!(score[2], true);
    assert_eq!(score[0][1], false);
    assert_eq!(score[0][0], true);
    assert_eq!(m.history.len(), MEMORY);
    let snapshot = m.encode();
    assert!(snapshot.len() < 2304);
    assert!(m.settle(&trial, 2, 32).is_none());
    assert!(m.settle(&trial, 2, 0).is_none());
    let mut unknown = trial;
    unknown["v"] = json!(VERSION + 1);
    assert!(m.settle(&unknown, 2, 2).is_none());
    assert_eq!(m.encode(), snapshot);
}

#[test]
fn both_heads_learn_and_survive_an_exact_round_trip() {
    let mut m = Engine::default();
    let a = sample("edit");
    let b = sample("search");
    for t in 0..160 {
        let (x, target) = if t % 2 == 0 { (a, 4) } else { (b, 0) };
        let trial = m.issue(x, [1, 1, 1], t);
        m.settle(&trial, target, t + 1).unwrap();
    }
    let bytes = m.encode();
    let mut loaded = Engine::decode(&bytes).unwrap();
    assert_eq!(loaded.encode(), bytes);
    for model in [&loaded.linear as &dyn Learner, &loaded.network] {
        let y = model.predict(a);
        assert!(y[4] > 0.8 && y[N] > 0.8);
        let z = model.predict(b);
        assert!(z[0] > 0.8 && z[N] < 0.2);
    }
    assert_eq!(loaded.issue(a, [1, 2, 2], 200)["pick"], 4);
    let mut bad = bytes.clone();
    bad[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(Engine::decode(&bad).is_none());
    assert!(Engine::decode(&bytes[..bytes.len() - 1]).is_none());
    assert!(Engine::decode(&[0; 4097]).is_none());
    let mut bad = bytes;
    *bad.last_mut().unwrap() = 255;
    assert!(Engine::decode(&bad).is_none());
}
#[test]
fn scope_time_version_and_retention_are_checked() -> Result<()> {
    let db = isolated_store()?;
    let mut f = Frame {
        db: &db,
        project: b"A",
        scope: b"tree",
        host: "codex",
        t: 100,
    };
    let mut m = Engine::default();
    let trial = m.issue(sample("inspect"), [1, 1, 1], 99);
    m.settle(&trial, 2, 100).unwrap();
    m.save(&f)?;
    f.host = "hermes";
    assert_eq!(Engine::load(&f)?.unwrap().history.len(), 1);
    f.project = b"B";
    assert!(Engine::load(&f)?.unwrap().history.is_empty());
    f.project = b"A";
    f.t = 99;
    assert!(Engine::load(&f)?.is_none());
    f.t = 101;
    db.execute("UPDATE predictor SET version=99", [])?;
    assert!(Engine::load(&f)?.is_none());
    f.t += 8 * DAY;
    f.trim()?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM predictor", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn no_training_across_privacy_or_task_boundaries() -> Result<()> {
    for stop in ["exposed", "closed", "restart", "omit", "expired"] {
        let db = isolated_store()?;
        let mut f = Frame {
            db: &db,
            project: b"A",
            scope: b"s",
            host: "codex",
            t: 100,
        };
        f.step("a", &json!({"action":"edit","edits":[]}), false)?;
        let mut next = json!({"action":"inspect"});
        match stop {
            "exposed" | "closed" => {
                db.execute(
                    "UPDATE streams SET body=json_set(body,?,json('true'))",
                    [format!("$.{stop}")],
                )?;
            }
            "restart" => next["restart"] = json!(true),
            "omit" => next["omit"] = json!(["check"]),
            _ => f.t += LEARN_SECONDS,
        }
        f.t += 1;
        f.step("a", &next, false)?;
        assert!(!db.table_exists(None, "predictor")?, "{stop}");
    }
    Ok(())
}

#[test]
fn learns_a_switch_then_recovers_when_the_work_changes() {
    let mut m = Engine::default();
    let x = sample("inspect");
    for i in 0..120 {
        let y = if i < 60 { 0 } else { 1 };
        let prediction = m.issue(x, [0, 1, 1], i);
        if (50..60).contains(&i) || i > 110 {
            assert_eq!(prediction["pick"], y);
        }
        m.settle(&prediction, y, i + 1).unwrap();
    }
}

#[test]
fn train_on_abstention_and_late_labels_without_changing_vote_losses() -> Result<()> {
    for (seconds, trial, reason) in [
        (1, false, "abstained"),
        (300, false, "abstained"),
        (31, true, "late"),
        (300, true, "late"),
        (301, true, "expired"),
    ] {
        let db = isolated_store()?;
        let mut f = Frame {
            db: &db,
            project: b"A",
            scope: b"s",
            host: "codex",
            t: 100,
        };
        let mut first = json!({"recent":["edit"]});
        if trial {
            first["trial"] = json!({"picks":["search","edit","edit"]});
        }
        let mut scores = json!({});
        let pick = f.adapt(&V::Null, &mut first, "debug", "", &mut scores)?;
        assert_eq!(pick.is_some(), trial);
        f.t += seconds;
        let mut next = json!({"recent":["edit","inspect"]});
        assert_eq!(f.adapt(&first, &mut next, "debug", "", &mut scores)?, None);
        assert_eq!(scores, json!({"training":reason}));
        let m = Engine::load(&f)?.unwrap();
        assert_eq!(m.loss, [0.; EXPERTS]);
        assert_eq!(m.history.len(), usize::from(seconds <= 300));
        if seconds <= 300 {
            assert_eq!(m.history[0].1, 1);
        }
    }
    Ok(())
}

#[test]
fn scored_pairs_are_not_trained_twice() -> Result<()> {
    let db = isolated_store()?;
    let mut f = Frame {
        db: &db,
        project: b"A",
        scope: b"s",
        host: "codex",
        t: 100,
    };
    let mut state = json!({"recent":["inspect"],"trial":{"picks":["edit","inspect","inspect"]}});
    let mut scores = json!({});
    f.adapt(&V::Null, &mut state, "debug", "", &mut scores)?;
    f.t += 30;
    let mut next = json!({"recent":["inspect","edit"]});
    f.adapt(&state, &mut next, "debug", "", &mut scores)?;
    assert!(scores["ensemble_v1"].is_array());
    assert!(scores.get("training").is_none());
    assert_eq!(Engine::load(&f)?.unwrap().history.len(), 1);
    Ok(())
}

fn event(i: i64, action: &str) -> V {
    json!({"host":"codex","sid":"s","action":action,"at":100+i,"assigned":true,"origin":"tool","goal":"review","omit":[]})
}
#[test]
fn replay_is_deterministic_forward_only_and_counts_identical_horizons() {
    let rows: Vec<_> = (0..240)
        .map(|i| event(i, ["inspect", "edit", "check"][i as usize % 3]))
        .collect();
    let report = sequence::evaluate(&rows);
    assert_eq!(report, sequence::evaluate(&rows));
    let x = &report["by_host"]["codex"];
    assert_eq!(x["next"]["evaluated"], 239);
    assert_eq!(x["third"]["evaluated"], 237);
    assert_eq!(x["next"]["repeat"]["hits"], 0);
    assert_eq!(x["third"]["repeat"]["hits"], 237);
    assert!(n(&x["next"]["gru"]["change_hits"]) > 190, "{x}");
    assert_eq!(x["check_after_action"]["evaluated"], 0);
    assert_eq!(report["automatic_promotion"], false);
}
#[test]
fn replay_breaks_on_exposure_omissions_resets_and_unrelated_streams() {
    for (key, value) in [
        ("blind_break", json!(true)),
        ("linked", json!(true)),
        ("reset", json!(true)),
        ("resumed", json!(true)),
        ("assigned", json!(false)),
        ("omit", json!(["edit"])),
        ("exposed", json!(true)),
        ("sid", json!("other")),
        ("host", json!("other")),
        ("origin", json!("request")),
        ("at", json!(99)),
        ("at", json!(131)),
    ] {
        let mut row = event(1, "edit");
        row[key] = value;
        let r = sequence::evaluate(&[event(0, "inspect"), row]);
        assert_eq!(r["by_host"]["codex"]["next"]["evaluated"], 0, "{key}");
    }
    let mut rows: Vec<_> = (0..4).map(|i| event(i, "edit")).collect();
    rows[3]["at"] = json!(400);
    assert_eq!(
        sequence::evaluate(&rows)["by_host"]["codex"]["third"]["evaluated"],
        1
    );
    rows[3]["at"] = json!(401);
    assert_eq!(
        sequence::evaluate(&rows)["by_host"]["codex"]["third"]["evaluated"],
        0
    );
}
#[test]
fn outcome_head_scores_before_training_and_rejects_unknown_checks() {
    let mut check = event(1, "check");
    check["origin"] = json!("runner");
    for (label, total, correct) in [("passed", 1, 1), ("failed", 1, 0), ("inconclusive", 0, 0)] {
        check["outcome"] = json!(label);
        let r = sequence::evaluate(&[event(0, "inspect"), check.clone()]);
        let c = &r["by_host"]["codex"]["check_after_action"];
        assert_eq!(c["evaluated"], total);
        assert_eq!(c["correct"], correct);
    }
}
#[test]
fn recurrent_state_is_bounded_and_interleaved_predictions_are_frozen() {
    let mut rows = vec![event(0, "inspect")];
    for i in 1..20 {
        let mut b = event(i, "edit");
        b["sid"] = json!("b");
        rows.push(b);
    }
    let before = sequence::evaluate(&rows);
    rows.push(event(21, "edit"));
    let after = sequence::evaluate(&rows);
    for head in ["gru", "linear", "neural"] {
        assert_eq!(
            before["by_host"]["codex"]["next"][head]["hits"],
            after["by_host"]["codex"]["next"][head]["hits"]
        );
    }
    let rows: Vec<_> = (0..130)
        .map(|i| {
            let mut v = event(i, "inspect");
            v["sid"] = json!(i.to_string());
            v
        })
        .collect();
    let r = sequence::evaluate(&rows);
    assert_eq!(r["evictions"], 2);
    assert_eq!(r["by_host"]["codex"]["next"]["evaluated"], 0);
}

#[test]
fn recurrent_head_keeps_simple_controls_on_changing_workflows() {
    let mut cases = Vec::new();
    for (ops, repeats) in [
        (&["attempt", "inspect", "edit", "check"][..], 36),
        (&["edit", "search", "inspect"][..], 51),
        (&["inspect", "edit"][..], 48),
    ] {
        for action in ops.iter().cycle().take(ops.len() * repeats) {
            cases.push(event(cases.len() as i64, action));
        }
    }
    let report = sequence::evaluate(&cases);
    for key in ["next", "third"] {
        let row = &report["by_host"]["codex"][key];
        assert!(
            n(&row["gru"]["hits"]) * 10 >= 9 * n(&row["linear"]["hits"]),
            "{row}"
        );
    }
}
