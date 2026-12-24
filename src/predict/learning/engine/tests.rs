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
    assert_eq!(scores["routing_v1"], json!([[true, true], [true, true]]));
    assert!(scores.get("training").is_none());
    assert_eq!(Engine::load(&f)?.unwrap().history.len(), 1);
    Ok(())
}

pub(super) fn event(i: i64, action: &str) -> V {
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

#[test]
fn public_prior_separates_fresh_sessions_and_never_bridges_checks() {
    let mut rows: Vec<_> = (0..10)
        .map(|i| {
            let mut e = event(i, "edit");
            e["session"] = json!("first");
            e
        })
        .collect();
    let read = |r: &[V]| sequence::evaluate(r)["by_host"]["codex"]["public_gru"].clone();
    let a = read(&rows);
    assert_eq!(a["all"]["evaluated"], 9);
    assert_eq!(a["later"]["evaluated"], 0);
    assert_eq!(a["weighting"]["discounted"], 3);
    for e in &mut rows[7..] {
        e["sid"] = json!("new");
        e["session"] = json!("second");
    }
    assert_eq!(read(&rows)["later"]["evaluated"], 2);
    rows[7]["at"] = rows[6]["at"].clone();
    assert_eq!(read(&rows)["later"]["evaluated"], 1);
    rows[7]["at"] = json!(1);
    assert_eq!(read(&rows)["later"]["evaluated"], 0);
    assert_eq!(
        sequence::evaluate(&rows)["integrity"]["timestamp_reversals"],
        1
    );
    rows[7]["at"] = json!(107);
    rows[8]["action"] = json!("check");
    assert_eq!(read(&rows)["later"]["evaluated"], 0);
    rows[8]["action"] = json!("edit");
    rows[8]["exposed"] = json!(true);
    assert_eq!(read(&rows)["later"]["evaluated"], 0);
}
#[test]
fn verified_outcomes_freeze_transitions_and_require_same_session_receipts() {
    let mut rows = Vec::new();
    for i in 0..10 {
        for (j, a) in ["check", "edit", "check"].into_iter().enumerate() {
            let mut e = event(i * 3 + j as i64, a);
            e["session"] = json!(format!("id{i}"));
            if a == "check" {
                e["origin"] = json!("runner");
                e["profile"] = json!("node");
                e["outcome"] = json!(if j == 0 || i == 9 { "failed" } else { "passed" });
            }
            rows.push(e)
        }
    }
    let score = |rows: &[V]| {
        sequence::evaluate(rows)["by_host"]["codex"]["verified_outcomes"]["node"].clone()
    };
    let x = score(&rows);
    assert_eq!(x["evaluated"], 3);
    assert_eq!(x["last"]["false_alarms"], 2);
    assert_eq!(x["action"]["correct"], 2);
    assert!(x["action"]["brier"].as_f64().unwrap() < x["last"]["brier"].as_f64().unwrap());
    rows[21]["origin"] = json!("tool");
    rows[24]["profile"] = json!("go");
    rows[27]["session"] = json!("id1");
    assert_eq!(score(&rows)["evaluated"], 0);
}

#[test]
fn private_layer_uses_only_earlier_supported_host_contexts() {
    let rows: Vec<_> = (0..100)
        .map(|i| {
            let mut row = event(i, "inspect");
            row["session"] = json!(if i < 70 { "a" } else { "b" });
            row
        })
        .collect();
    let read = |rows: &[V], host: &str| {
        sequence::evaluate(rows)["by_host"][host]["public_gru"][extension::KEYS[0]].clone()
    };
    let r = read(&rows, "codex");
    assert_eq!(r["later"]["next"]["evaluated"], 29);
    if extension::HAS_AUXILIARY {
        assert_eq!(r["later"]["third"]["evaluated"], 27);
    } else {
        assert!(r["later"].get("third").is_none());
        assert!(r["all"].get("switch_brier").is_none());
    }
    assert_eq!(r["adjusted"], 28);
    assert_ne!(
        r["later"]["next"]["brier"],
        r["personalized_later"]["brier"]
    );
    assert_eq!(r["persistent"], false);
    for flag in ["session", "host", "pace", "anonymous", "receipt"] {
        let mut sample = rows.clone();
        let mut host = "codex";
        match flag {
            "host" => {
                host = "antigravity";
                for e in &mut sample[70..] {
                    e["host"] = json!(host);
                }
            }
            "session" => {
                for e in &mut sample[70..] {
                    e["session"] = json!("a");
                }
            }
            "pace" => {
                for (i, e) in sample[70..].iter_mut().enumerate() {
                    e["at"] = json!(170 + i * 10);
                }
            }
            "anonymous" => {
                for e in &mut sample[..70] {
                    e["session"] = V::Null;
                }
            }
            _ => {
                sample[70] = json!({"at":170,"host":"codex","origin":"runner","sid":"s","session":"b","assigned":true,"action":"check","profile":"go","outcome":"failed"});
            }
        }
        let v = read(&sample, host);
        assert_eq!(v["adjusted"], 0, "{flag}");
        assert_eq!(v["personalized_later"], v["later"]["next"], "{flag}");
    }
}

#[test]
fn guard_requires_independent_context_support_per_model() {
    let mut rows: Vec<_> = (0..100)
        .map(|i| {
            let mut e = event(i, "inspect");
            e["session"] = json!(if i < 70 { 0 } else { 3 }.to_string());
            e
        })
        .collect();
    for sessions in 1..=3 {
        for (i, row) in rows[..70].iter_mut().enumerate() {
            row["session"] = json!((i * sessions / 70).to_string());
        }
        let r = sequence::evaluate(&rows);
        for key in extension::KEYS {
            let m = &r["by_host"]["codex"]["public_gru"][key];
            assert_eq!(m["adjusted"], 28);
            if sessions < 3 {
                assert_eq!(m["supported_adjustments"], 0);
                assert_eq!(m["supported_later"], m["later"]["next"]);
            } else {
                assert_eq!(m["supported_adjustments"], 28);
                assert_eq!(m["supported_later"], m["personalized_later"]);
            }
        }
    }
}
#[test]
fn verified_rechecks_respect_tracking_and_total_age() {
    let mut rows = Vec::new();
    for i in 0..10 {
        for (offset, action) in [
            (0, "check"),
            (150, "edit"),
            (if i == 9 { 301 } else { 300 }, "check"),
        ] {
            let mut r = event(i * 400 + offset, action);
            r["session"] = json!(format!("a{i}"));
            if action == "check" {
                r["profile"] = json!("node");
                r["origin"] = json!("runner");
                r["outcome"] = json!(if offset == 0 { "failed" } else { "passed" });
            } else {
                r["tracked"] = json!(i != 8);
            }
            rows.push(r);
        }
    }
    let r = sequence::evaluate(&rows);
    let v = &r["by_host"]["codex"]["verified_outcomes"]["node"];
    assert_eq!(v["evaluated"], 2);
    for k in ["after_tracked_edit", "without_tracked_edit"] {
        assert_eq!(v["rechecks_after_failure"][k]["evaluated"], 1);
    }
}

#[test]
fn routing_holdout_stays_within_project_client_and_known_task() {
    let mut rows: Vec<_> = (0..100)
        .map(|i| {
            let mut row = event(i, "inspect");
            row["session"] = json!(if i < 70 {
                format!("train{}", i / 24)
            } else {
                "test".to_owned()
            });
            row
        })
        .collect();
    let routing = |rows: &[V], host: &str| {
        sequence::evaluate(rows)["by_host"][host]["public_gru"]["routing"].clone()
    };
    let r = routing(&rows, "codex");
    assert_eq!(r["task_support"], 29);
    assert_eq!(r["task"]["evaluated"], 29);
    for e in &mut rows[70..] {
        e["goal"] = json!("unclassified");
    }
    let cold = routing(&rows, "codex");
    assert_eq!(cold["task_support"], 0);
    assert_eq!(cold["project"], cold["task"]);
    for e in &mut rows[70..] {
        e["host"] = json!("hermes");
    }
    assert_eq!(routing(&rows, "hermes")["project_support"], 0);
    for e in &mut rows[70..] {
        e["host"] = json!("codex");
        e["session"] = json!("train0");
    }
    assert_eq!(routing(&rows, "codex")["task"]["evaluated"], 0);
}

#[test]
fn direction_online_tracks_changes_and_censors_invalid_pairs() {
    let replay = |rows: &[V]| sequence::evaluate(rows)["by_host"]["codex"]["direction"].clone();
    let mut rows: Vec<_> = (0..220)
        .map(|i| event(i, ["search", "edit", "inspect", "edit"][i as usize % 4]))
        .collect();
    let r = replay(&rows);
    assert_eq!(r["shadow"], true);
    assert_eq!(r["online"]["evaluated"], 219);
    assert_eq!(r["online"]["changes"], 219);
    assert_eq!(r["online"]["false_alarms"], 0);
    // 66 held events create 65 pairs issued strictly after the cutoff.
    assert_eq!(r["later_online"]["change_hits"], 65);
    for (key, value) in [
        ("reset", json!(true)),
        ("blind_break", json!(true)),
        ("resumed", json!(true)),
        ("linked", json!(true)),
        ("session", json!("another")),
        ("at", json!(500)),
        ("sid", json!("other")),
        ("omit", json!(["edit"])),
        ("exposed", json!(true)),
    ] {
        let mut pair = rows[..2].to_vec();
        pair[1][key] = value;
        assert_eq!(replay(&pair)["online"]["evaluated"], 0, "{key}");
    }
    rows.iter_mut().for_each(|r| r["action"] = json!("inspect"));
    let stable = replay(&rows);
    assert_eq!(stable["online"]["false_alarms"], 0);
    assert_eq!(stable["online"]["hits"], 219);
    assert_eq!(stable["online"]["destination_hits_given_switch"], 0);
}

#[test]
fn direction_predictions_are_fixed_before_intervening_streams() {
    let mut rows = vec![event(0, "search")];
    for i in 0..24 {
        let mut e = event(i, if i % 2 == 0 { "search" } else { "edit" });
        e["sid"] = json!("parallel");
        rows.push(e);
    }
    let run =
        |rows: &[V]| sequence::evaluate(rows)["by_host"]["codex"]["direction"]["online"].clone();
    let first = run(&rows);
    rows.push(event(29, "search"));
    let second = run(&rows);
    assert_eq!(n(&second["hits"]), n(&first["hits"]) + 1);
    assert_eq!(second["false_alarms"], first["false_alarms"]);
    assert_eq!(second["change_hits"], first["change_hits"]);
    assert_eq!(second, run(&rows));
}

fn timing_replay(rows: &[V]) -> V {
    sequence::evaluate(rows)["by_host"]["codex"]["direction"]["online"].clone()
}

#[test]
fn timing_requires_verified_same_profile_outcomes() {
    let mut rows: Vec<_> = (0..10).map(|i| event(i, "check")).collect();
    for (i, e) in rows.iter_mut().enumerate() {
        e["session"] = json!("session");
        e["origin"] = json!("runner");
        e["profile"] = json!("node");
        e["outcome"] = json!(
            [
                "failed",
                "failed",
                "passed",
                "failed",
                "passed",
                "inconclusive",
                "failed",
                "failed",
                "failed",
                "passed"
            ][i]
        );
    }
    rows[4]["profile"] = json!("go");
    rows[7]["origin"] = json!("tool");
    rows[8]["action"] = json!("attempt");
    let r = timing_replay(&rows);
    let c = &r["timing"]["coverage"];
    assert_eq!(c["failure"], 3);
    assert_eq!(c["retry_failure"], 1);
    assert_eq!(c["recovered"], 1);
    assert_eq!(c["pass"], 1);
    rows[1]["reset"] = json!(true);
    assert_eq!(
        timing_replay(&rows)["timing"]["coverage"]["retry_failure"],
        0
    );
}

#[test]
fn timing_uses_only_confirmed_targets_in_the_same_stream() {
    let mut rows: Vec<_> = (0..8).map(|i| event(i, "inspect")).collect();
    for (i, e) in rows.iter_mut().enumerate() {
        e["session"] = json!("s");
        e["observed"] = json!([format!("{:032x}", i / 2)]);
    }
    rows[3]["observed"] = V::Null;
    rows[3]["requested"] = rows[2]["observed"].clone();
    rows[4]["session"] = json!("other");
    rows[6]["action"] = json!("edit");
    rows[6]["tracked"] = json!(true);
    rows[6]["edits"] = rows[6]["observed"].clone();
    let r = timing_replay(&rows);
    let c = &r["timing"]["coverage"];
    assert_eq!(c["read_again"], 1);
    assert_eq!(c["read_new"], 1);
    assert_eq!(c["edit_new"], 1);
    assert!(!r.to_string().contains("00000000000000000000000000000000"));
    for e in &mut rows {
        e["observed"] = V::Null;
        e["tracked"] = json!(false);
    }
    let plain = timing_replay(&rows);
    assert_eq!(plain["switch_brier"], plain["timing"]["switch_brier"]);
    assert_eq!(
        plain["switch_only"]["detected"],
        plain["timing"]["detected"]
    );
}

#[test]
fn timing_learns_delayed_outcome_effect_without_changing_baseline() {
    let mut rows = Vec::new();
    let mut seed = 123u32;
    for _ in 0..240 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let failed = seed >> 31 == 1;
        let mut e = event(rows.len() as i64, "check");
        e["session"] = json!("s");
        e["origin"] = json!("runner");
        e["profile"] = json!("go");
        e["outcome"] = json!(if failed { "failed" } else { "passed" });
        rows.push(e);
        if failed {
            let mut next = event(rows.len() as i64, "edit");
            next["session"] = json!("s");
            rows.push(next);
        }
    }
    let before = timing_replay(&rows);
    let timing = &before["timing"];
    let misses = timing["misses_by_target"].as_object().unwrap();
    let sum = |key: &str| {
        misses
            .values()
            .map(|row| row[key].as_u64().unwrap())
            .sum::<u64>()
    };
    let changes = before["changes"].as_u64().unwrap();
    assert_eq!(
        sum("timing") + timing["detected"].as_u64().unwrap(),
        changes
    );
    assert_eq!(
        sum("destination") + timing["change_hits"].as_u64().unwrap(),
        timing["detected"].as_u64().unwrap()
    );
    let stages = &timing["completion"];
    assert!(stages["entry"]["evaluated"].as_u64().unwrap() > 0);
    assert_eq!(
        stages["entry"]["evaluated"].as_u64().unwrap()
            + stages["continuation"]["evaluated"].as_u64().unwrap()
            + 1,
        before["evaluated"].as_u64().unwrap()
    );
    for e in &mut rows {
        e["profile"] = V::Null;
    }
    let control = timing_replay(&rows);
    assert_eq!(before["switch_brier"], control["switch_brier"]);
    assert!(
        before["timing"]["switch_brier"].as_f64().unwrap()
            < before["switch_brier"].as_f64().unwrap()
    );
    assert_eq!(control["timing"]["coverage"]["failure"], 0);
}

#[test]
fn run_vote_requires_comparable_prior_evidence() {
    let mut m = Engine::default();
    let x = sample("inspect");
    let repeat = point(x.action());
    let next = sample("edit").action();
    for _ in 0..8 {
        for other in [
            Features::encode(&json!(["inspect", "inspect"]), "codex", "debug", "").unwrap(),
            Features::encode(&json!(["inspect"]), "antigravity", "debug", "").unwrap(),
            Features::encode(&json!(["inspect"]), "codex", "debug", "failed").unwrap(),
        ] {
            m.train(other, next);
        }
    }
    m.train(x, next);
    m.train(x, next);
    assert_eq!(m.challengers(x, repeat, x.action()), [x.action(); 2]);
    m.train(x, next);
    assert_eq!(m.challengers(x, repeat, x.action()), [x.action(), next]);
    m.train(x, x.action());
    assert_eq!(m.challengers(x, repeat, x.action()), [x.action(); 2]);
}

#[test]
fn session_routes_require_prior_settled_pairs_in_the_same_stream() {
    let mut rows: Vec<_> = (0..4).map(|i| event(i, "inspect")).collect();
    assert_eq!(timing_replay(&rows)["session"]["supported"], 0);
    for e in &mut rows {
        e["session"] = json!("a");
    }
    assert_eq!(timing_replay(&rows[..2])["session"]["supported"], 0);
    assert_eq!(timing_replay(&rows)["session"]["supported"], 2);
    for (key, value) in [
        ("session", json!("b")),
        ("sid", json!("elsewhere")),
        ("reset", json!(true)),
        ("blind_break", json!(true)),
        ("exposed", json!(true)),
        ("linked", json!(true)),
        ("resumed", json!(true)),
        ("omit", json!(["edit"])),
    ] {
        let mut split = rows.clone();
        split[2][key] = value;
        split[3]["session"] = split[2]["session"].clone();
        split[3]["sid"] = split[2]["sid"].clone();
        assert_eq!(timing_replay(&split)["session"]["supported"], 0, "{key}");
    }
}

#[test]
fn direction_accounts_for_misses_and_slow_followups_without_credit() {
    let mut rows: Vec<_> = [0, 30, 61, 361, 662]
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            let mut e = event(t, ["inspect", "search", "edit", "inspect", "edit"][i]);
            e["session"] = json!("s");
            e
        })
        .collect();
    let report = |r: &[V]| sequence::evaluate(r)["by_host"]["codex"]["direction"].clone();
    let result = report(&rows);
    assert_eq!(result["outside_horizon"], json!({"observed":2,"changes":2}));
    let a = &result["online"];
    assert_eq!(a["evaluated"], 1);
    assert_eq!(a["timing"]["misses_by_target"]["search"]["timing"], 1);
    assert_eq!(a["session"]["supported"], 0);
    rows[2]["reset"] = json!(true);
    assert_eq!(report(&rows)["outside_horizon"]["observed"], 1);
}

#[test]
fn session_comparison_reconciles_switch_errors_and_net_wins() {
    let mut rows = Vec::new();
    for i in 0..240 {
        let mut e = event(
            i,
            ["search", "edit", "inspect", "edit", "edit"][i as usize % 5],
        );
        e["session"] = json!(format!("session-{}", i / 20));
        rows.push(e);
    }
    let a = timing_replay(&rows);
    let t = &a["timing"];
    let b = &a["session"];
    let missed: i64 = TOOLS
        .iter()
        .map(|k| {
            let m = &t["misses_by_target"][*k];
            n(&m["timing"]) + n(&m["destination"])
        })
        .sum();
    assert_eq!(missed + n(&t["change_hits"]), n(&a["changes"]));
    let net = |v: &V| n(&v["change_hits"]) - n(&v["false_alarms"]);
    assert_eq!(net(b) - net(t), n(&b["wins"]) - n(&b["losses"]));
    assert_eq!(a, timing_replay(&rows));
}

fn departures(rows: &[V]) -> V {
    sequence::evaluate(rows)["by_host"]["codex"]["departures"].clone()
}

#[test]
fn first_departure_counts_returns_but_never_incomplete_windows() {
    let mut rows: Vec<_> = [0, 30, 61, 300]
        .into_iter()
        .enumerate()
        .map(|(i, t)| event(t, ["inspect", "search", "inspect", "inspect"][i]))
        .collect();
    let r = departures(&rows);
    assert_eq!(r["next"]["online"]["evaluated"], 1);
    assert_eq!(r["extended"]["online"]["evaluated"], 3);
    assert_eq!(r["workflow"]["online"]["changes"], 1);
    assert_eq!(r["workflow"]["online"]["supported"], 0);
    assert_eq!(departures(&rows[..3])["workflow"]["online"]["evaluated"], 0);
    rows[3]["at"] = json!(401);
    assert_eq!(departures(&rows)["workflow"]["online"]["evaluated"], 0);
    for (key, value) in [
        ("reset", json!(true)),
        ("linked", json!(true)),
        ("resumed", json!(true)),
        ("blind_break", json!(true)),
        ("session", json!("s")),
        ("exposed", json!(true)),
        ("sid", json!("other")),
        ("omit", json!(["inspect"])),
        ("at", json!(98)),
    ] {
        let mut split = rows.clone();
        split[3]["at"] = json!(400);
        split[1][key] = value;
        assert_eq!(
            departures(&split)["workflow"]["online"]["evaluated"],
            0,
            "{key}"
        );
    }
}

#[test]
fn completion_is_forward_only_and_compares_the_same_pairs() {
    let mut rows: Vec<_> = (0..200)
        .map(|i| event(i, ["check", "edit", "edit", "edit", "edit"][i as usize % 5]))
        .collect();
    let cold = departures(&rows);
    for e in &mut rows {
        e["session"] = json!("s");
    }
    let result = departures(&rows);
    for name in ["next", "extended", "workflow"] {
        let c = &cold[name]["online"];
        assert_eq!(c["supported"], 0);
        assert_eq!(c["action"], c["completion"]);
        for part in ["online", "later_online"] {
            let r = &result[name][part];
            let net = |k: &str| n(&r[k]["change_hits"]) - n(&r[k]["false_alarms"]);
            assert!(n(&r["supported"]) > 0);
            assert_eq!(
                net("completion") - net("action"),
                n(&r["wins"]) - n(&r["losses"])
            );
        }
    }
    assert_eq!(result, departures(&rows));
    assert_eq!(result["workflow"]["later_online"]["evaluated"], 57);
    rows[190]["at"] = json!(99);
    assert_eq!(
        departures(&rows)["workflow"]["later_online"]["evaluated"],
        0
    );
}

#[test]
fn completion_never_learns_a_window_before_it_closes() {
    let rows: Vec<_> = (0..7)
        .map(|i| {
            let mut e = event(i, "inspect");
            e["session"] = json!("s");
            e["tool_ok"] = json!(true);
            e
        })
        .collect();
    let r = departures(&rows);
    // At issue time for the fourth forecast, only the cold first one has settled.
    assert_eq!(r["workflow"]["online"]["supported"], 0);
    assert_eq!(
        r["workflow"]["signals"]["tool_ok"],
        json!({"observed":4,"changed":0})
    );
    assert_eq!(r["next"]["online"]["supported"], 4);
}

#[test]
fn departures_agree_with_independent_forward_scan() {
    for mut seed in [7u32, 83, 213, 9001] {
        let mut time = 0;
        let rows: Vec<_> = (0..300)
            .map(|_| {
                seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
                time += [0, 1, 30, 31, 125, 300, 301][seed as usize % 7];
                let mut e = event(time, TOOLS[(seed >> 16) as usize % TOOLS.len()]);
                e["session"] = json!("s");
                e["reset"] = json!(seed.is_multiple_of(17));
                e
            })
            .collect();
        let r = departures(&rows);
        for (name, k, limit) in [("next", 1, 30), ("extended", 1, 300), ("workflow", 3, 300)] {
            let mut total = 0;
            let mut changed = 0;
            for w in rows.windows(k + 1) {
                if n(&w[k]["at"]) - n(&w[0]["at"]) > limit
                    || w[1..].iter().any(|e| e["reset"] == true)
                {
                    continue;
                }
                total += 1;
                changed += usize::from(w[1..].iter().any(|e| e["action"] != w[0]["action"]));
            }
            let v = &r[name]["online"];
            assert_eq!(v["evaluated"], total);
            assert_eq!(v["changes"], changed);
            let net = |k: &str| n(&v[k]["change_hits"]) - n(&v[k]["false_alarms"]);
            assert_eq!(
                net("completion") - net("action"),
                n(&v["wins"]) - n(&v["losses"])
            );
        }
    }
}

#[test]
fn alignment_masks_only_the_client() {
    let encode = |host, result| {
        Features::from_ops(&[json!("search"), json!("check")], host, "review", result)
            .unwrap()
            .neutral()
            .0
    };
    for host in ["codex", "antigravity", "hermes", "claude"] {
        assert_eq!(encode(host, "failed"), encode("", "failed"));
        assert_ne!(encode(host, "failed"), encode(host, "passed"));
    }
}

fn alignment_events(n: i64) -> Vec<V> {
    (0..n)
        .map(|i| {
            let mut e = event(i, ["inspect", "edit", "search", "check"][i as usize % 4]);
            e["session"] = json!(format!("private-session-{}", i / 10));
            e["host"] = json!(if i >= n * 7 / 10 {
                "hermes"
            } else if i / 10 % 2 == 0 {
                "codex"
            } else {
                "antigravity"
            });
            e
        })
        .collect()
}
#[test]
fn alignment_transfers_only_complete_unexposed_sessions() {
    let rows = alignment_events(100);
    let r = sequence::evaluate(&rows);
    assert_eq!(r, sequence::evaluate(&rows));
    assert_eq!(r["automatic_promotion"], false);
    assert!(!r.to_string().contains("private-session"));
    let fit = &r["alignment"];
    assert_eq!(fit["training_windows"], 49);
    assert_eq!(fit["training_clients"], 2);
    assert_eq!(arr(&fit["support"]).iter().map(n).sum::<i64>(), 49);
    assert_eq!(r["by_host"]["hermes"]["alignment"]["evaluated"], 21);
    for host in ["codex", "antigravity"] {
        assert_eq!(r["by_host"][host]["alignment"]["evaluated"], 0);
    }
}
#[test]
fn alignment_respects_breaks_and_abstains_on_collapse() {
    let rows = alignment_events(20);
    let score = |rows: &[V]| {
        sequence::evaluate(rows)["by_host"]["hermes"]["alignment"]["evaluated"].clone()
    };
    assert_eq!(score(&rows), 3);
    for (field, value) in [
        ("exposed", json!(true)),
        ("reset", json!(true)),
        ("linked", json!(true)),
        ("blind_break", json!(true)),
        ("resumed", json!(true)),
        ("sid", json!("another")),
        ("session", json!("")),
        ("assigned", json!(false)),
        ("omit", json!(["hidden"])),
        ("at", json!(80)),
    ] {
        let mut split = rows.clone();
        split[17][field] = value;
        // Interleaving another stream leaves five receipts in the first one.
        assert_eq!(score(&split), if field == "sid" { 2 } else { 0 }, "{field}");
    }
    let mut gap = rows.clone();
    for row in &mut gap[17..] {
        row["at"] = json!(n(&row["at"]) + 1000);
    }
    assert_eq!(score(&gap), 0);
    let mut collapsed = rows.clone();
    for row in &mut collapsed[..14] {
        row["action"] = json!("edit");
    }
    assert_eq!(score(&collapsed), 0);
    let mut seen = rows;
    seen[13]["host"] = json!("hermes");
    assert_eq!(score(&seen), 0);
}

#[test]
fn held_sessions_cannot_retrain_the_route_or_change_earlier_grades() {
    let mut rows = alignment_events(1600);
    let mut seed = 171u32;
    for row in &mut rows {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        row["action"] = json!(TOOLS[(seed >> 16) as usize % TOOLS.len()]);
    }
    let before = sequence::evaluate(&rows);
    let votes = n(&before["alignment"]["routing"]["session_votes"]);
    assert!(votes > 0 && votes <= 112 * 30);
    for row in &mut rows[1120..] {
        row["action"] = json!("edit");
    }
    let after = sequence::evaluate(&rows);
    assert_eq!(before["alignment"], after["alignment"]);
    assert_eq!(after["alignment"]["routing"]["shadow"], true);
    assert_ne!(
        before["by_host"]["hermes"]["alignment"]["changes"],
        after["by_host"]["hermes"]["alignment"]["changes"]
    );
    let r = &before["by_host"]["hermes"]["alignment"];
    assert_eq!(
        n(&r["routed"]["hits"]) - n(&r["suffix"]["hits"]),
        n(&r["routing"]["wins"]) - n(&r["routing"]["losses"])
    );
}

#[test]
fn reliability_grades_complete_unseen_windows_only_and_never_delivers() {
    let mut rows = alignment_events(100);
    for (i, row) in rows.iter_mut().enumerate() {
        if i >= 70 {
            row["host"] = json!(["codex", "antigravity", "hermes"][(i - 70) / 10]);
        }
    }
    let report = sequence::evaluate(&rows);
    for host in ["codex", "antigravity", "hermes"] {
        let a = &report["by_host"][host]["alignment"];
        for (h, count) in [("next", 9), ("third", 7)] {
            let r = &a["reliability"][h];
            assert_eq!(r["evaluated"], count);
            assert_eq!(
                r["sources"]
                    .as_object()
                    .unwrap()
                    .values()
                    .map(n)
                    .sum::<i64>(),
                count
            );
            assert_eq!(
                n(&r["context"]["hits"]) - n(&r["operation"]["hits"]),
                n(&r["wins"]) - n(&r["losses"])
            );
            assert!(n(&r["calibrated"]["issued"]) <= n(&r["raw"]["issued"]));
            let s = &r["shadow"];
            assert_eq!(s["delivered"], 0);
            assert_eq!(
                n(&s["silent"]) + n(&s["suggest"]["issued"]) + n(&s["prepare"]["issued"]),
                count
            );
            assert!(s["tokens_saved"].is_null() && s["tool_calls_saved"].is_null());
        }
        assert_eq!(a["reliability"]["third"]["operation"], a["routed"]);
    }
    rows[73]["exposed"] = json!(true);
    let r = sequence::evaluate(&rows);
    let a = &r["by_host"]["codex"]["alignment"]["reliability"];
    assert_eq!(a["next"]["evaluated"], 7);
    assert_eq!(a["third"]["evaluated"], 3);
    rows[71]["at"] = json!(1);
    let r = sequence::evaluate(&rows);
    for h in ["next", "third"] {
        assert_eq!(
            r["by_host"]["hermes"]["alignment"]["reliability"][h]["evaluated"],
            0
        );
    }
}

#[test]
fn later_sessions_cannot_change_frozen_confidence_or_routing() {
    let mut rows = alignment_events(1000);
    let before = sequence::evaluate(&rows);
    for (i, row) in rows[700..990].iter_mut().enumerate() {
        row["action"] = json!(["attempt", "edit"][i % 2]);
        row["after_tool_error"] = json!(true);
        row["goal"] = json!("debug");
    }
    // Compare only the final session under a distinct host to isolate its grades.
    for row in &mut rows[990..] {
        row["host"] = json!("claude");
    }
    let mut control = alignment_events(1000);
    for row in &mut control[990..] {
        row["host"] = json!("claude");
    }
    let changed = sequence::evaluate(&rows);
    assert_eq!(changed["alignment"], before["alignment"]);
    assert_eq!(
        changed["by_host"]["claude"]["alignment"],
        sequence::evaluate(&control)["by_host"]["claude"]["alignment"]
    );
}
