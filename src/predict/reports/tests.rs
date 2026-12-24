use super::*;

fn insert(db: &Connection, host: &str, at: i64, event: V, exposed: bool) -> Result<()> {
    db.execute(
        "INSERT INTO episodes VALUES(?,?,'debug',?,'',?,?,?)",
        params![
            b"p",
            host,
            s(&event["action"]),
            at,
            json!({"v3":event}).to_string(),
            exposed
        ],
    )?;
    Ok(())
}

#[test]
fn censored_windows_and_collection_exclusions() -> Result<()> {
    let db = isolated_store()?;
    for (i, action) in ["search", "inspect", "search", "inspect"]
        .iter()
        .enumerate()
    {
        insert(
            &db,
            "codex",
            10 + i as i64,
            json!({"assigned":true,"action":action,"origin":"tool","sid":"private","forecast":{"next":"inspect","workflow":"inspect"},"reset":i==2}),
            false,
        )?;
    }
    insert(&db, "hermes", 2, json!({"assigned":true}), true)?;
    insert(&db, "hermes", 1, json!({"assigned":false}), false)?;
    insert(&db, "claude", 600, json!({"assigned":true}), false)?;
    insert(
        &db,
        "antigravity",
        3,
        json!({"assigned":true,"origin":"tool","linked":true}),
        false,
    )?;
    let r = report(&db, b"p", 100, "--readiness")?;
    assert_eq!(r["collection"]["hermes"]["coverage"], "excluded_only");
    assert_eq!(r["collection"]["antigravity"]["coverage"], "linked_only");
    assert_eq!(r["unobserved_hosts"], json!(["claude"]));
    assert_eq!(r["excluded_events"], 2);
    let c = &r["by_host"]["codex"]["capabilities"];
    assert_eq!(c["next"]["hits"], 2);
    assert_eq!(c["next"]["evaluated"], 2);
    assert_eq!(c["workflow"]["opportunities"], 0);
    assert_eq!(c["next"]["sessions"], 1);
    assert_eq!(c["next"]["state"], "collecting");
    assert!(!r.to_string().contains("private"));
    assert_eq!(r["automatic_promotion"], false);
    Ok(())
}

#[test]
fn replay_uses_discounted_peer_patterns_without_writing_live_state() -> Result<()> {
    let db = isolated_store()?;
    for i in 0..16 {
        let host = if i == 15 { "hermes" } else { "codex" };
        for (j, action) in ["debug", "search", "inspect", "edit"].iter().enumerate() {
            insert(
                &db,
                host,
                10 * i + j as i64,
                json!({"assigned":true,"action":action,"origin":"tool","sid":format!("actor-{i}"),"intent":if j==0{"debug"}else{""},"reset":j==0,"needs":[],"omit":[],"refs":[],"edits":[],"profile":"","preferences":[],"branches":[]}),
                false,
            )?;
        }
    }
    let before = db.total_changes();
    let result = report(&db, b"p", 200, "--replay")?;
    let host = &result["by_host"]["hermes"];
    assert_eq!(host["cold_replay"]["immediate"]["issued"], 3);
    assert_eq!(host["cold_replay"]["immediate"]["hits"], 2);
    assert_eq!(db.total_changes(), before);
    assert_eq!(report(&db, b"p", 200, "--replay")?, result);
    Ok(())
}

fn research_set(shift: bool) -> Result<Connection> {
    let db = isolated_store()?;
    for i in 0..120 {
        let action = if shift && i >= 97 {
            "search"
        } else {
            "inspect"
        };
        insert(
            &db,
            "codex",
            10000 + i * 10,
            json!({"assigned":true,"action":action,"session":format!("private-{}",i/4),"decision_v":1,"decision":{"key":["agent","debug","search",0,"none",0],"actual":action,"top":"inspect","reason":"ranked","seconds":4,"brier":0.01}}),
            false,
        )?;
    }
    Ok(db)
}

#[test]
fn holdout_shift_never_changes_the_frozen_finalist() -> Result<()> {
    let db = research_set(false)?;
    let normal = report(&db, b"p", 12000, "--research")?;
    let shifted = report(&research_set(true)?, b"p", 12000, "--research")?;
    assert_eq!(normal["by_host"]["codex"]["candidates"], 16);
    let [a, b] = [&normal, &shifted].map(|v| &v["by_host"]["codex"]["roles"]["agent"]);
    assert_eq!(a["candidate"], b["candidate"]);
    assert_eq!(a["rejection_memory"], b["rejection_memory"]);
    assert_eq!(a["rejection_memory"]["previous"], 0);
    assert_eq!(a["development"], b["development"]);
    assert_eq!(a["candidate"]["context"], "exact");
    assert_eq!(a["holdout"]["wrong"], 0);
    assert!(n(&b["holdout"]["wrong"]) > 0);
    let again = report(&db, b"p", 12001, "--research")?;
    assert_eq!(again["status"], "no_new_data");
    assert_eq!(list(&again["history"]).len(), 1);
    assert_eq!(
        again["history"][0]["hosts"]["codex"]["agent"]["rejection_memory"],
        a["rejection_memory"]
    );
    let expired = report(&db, b"p", 12001 + 7 * DAY, "--research")?;
    assert_eq!(expired["history"], json!([]));
    assert!(!again.to_string().contains("private-"));
    assert_eq!(
        db.query_row("SELECT count(*) FROM patterns", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn invalid_choices_pause_and_clock_reversal_do_not_write_history() -> Result<()> {
    let db = research_set(false)?;
    insert(
        &db,
        "codex",
        11300,
        json!({"assigned":true,"decision_v":1,"session":"invalid","decision":{"key":["agent","debug","search",1,"none",0],"actual":"edit","seconds":1,"top":"inspect","reason":"ranked","brier":0.3}}),
        false,
    )?;
    assert_eq!(
        report(&db, b"p", 12000, "--research")?["status"],
        "rejected"
    );
    db.execute("UPDATE episodes SET seen=9900 WHERE seen=11300", [])?;
    assert_eq!(
        report(&db, b"p", 12000, "--research")?["status"],
        "clock_reversal"
    );
    db.execute("UPDATE meta SET paused=1", [])?;
    assert_eq!(
        report(&db, b"p", 12000, "--research")?["status"],
        "disabled"
    );
    assert!(!exists(&db, "research")?);
    Ok(())
}

#[test]
fn recovery_respects_resets_and_requires_a_matching_probe() {
    let rows = [
        json!({"sid":"s","session":"s","origin":"runner","action":"check","profile":"go","outcome":"failed","at":1,"experiment":{"options":3,"same_file":true}}),
        json!({"sid":"s","session":"s","action":"inspect","at":9,"experiment":{"read":[1,8,3]}}),
        json!({"sid":"s","session":"s","origin":"runner","action":"check","profile":"go","outcome":"failed","at":12,"experiment":{"options":1}}),
        json!({"sid":"s","session":"s","action":"inspect","at":20,"reset":true,"experiment":{"read":[1,8,1]}}),
    ];
    let r = recovery::summary(&Series::new(rows.iter().collect()));
    assert_eq!(r["counts"]["graded"], 1);
    assert_eq!(r["counts"]["ungraded"], 1);
    assert_eq!(r["next_step_recheck"]["inspect"]["failed"], 1);
    assert_eq!(r["sent"], 0);
}

#[test]
fn demo_scores_the_same_pick_against_both_outcomes() {
    assert!(demo_hit("inspect"));
    assert!(!demo_hit("edit"));
}

#[test]
fn summary_filters_identifiers_and_matches_blind_readiness() -> Result<()> {
    let db = isolated_store()?;
    let summary = |at| report(&db, b"p", at, "--summary");
    assert_eq!(summary(100)?["by_host"], json!({}));
    for (i, action) in ["search", "inspect", "edit"].iter().enumerate() {
        insert(
            &db,
            "codex",
            10 + i as i64,
            json!({"assigned":true,"action":action,"sid":"PRIVATE","origin":"tool","forecast":{"next":"inspect"},"refs":["PRIVATE_FILE"]}),
            false,
        )?;
    }
    insert(
        &db,
        "PRIVATE_HOST",
        12,
        json!({"assigned":true,"action":"PRIVATE_ACTION"}),
        false,
    )?;
    insert(
        &db,
        "hermes",
        11,
        json!({"assigned":true,"action":"PRIVATE"}),
        true,
    )?;
    let r = summary(100)?;
    let h = &r["by_host"]["codex"];
    let full = report(&db, b"p", 100, "--readiness")?;
    let reference = &full["by_host"]["codex"]["capabilities"]["next"];
    for key in ["accuracy", "hits", "sessions", "coverage"] {
        assert_eq!(h[key], reference[key])
    }
    assert_eq!(h["graded"], 2);
    assert_eq!(h["tools"], 3);
    assert_eq!(h["requests"], 0);
    assert!(summary_text(&r).contains("no direct requests"));
    assert!(!summary_text(&r).contains("· shadow ·"));
    assert_eq!(h["accuracy"], 0.5);
    assert_eq!(r["by_host"]["hermes"]["accuracy"], V::Null);
    assert_eq!(r["by_host"]["hermes"]["coverage"], V::Null);
    assert_eq!(r["excluded_events"], 1);
    for view in [r.to_string(), summary_text(&r)] {
        assert!(!view.contains("PRIVATE"));
        assert!(!view.contains("inspect"));
    }
    assert_eq!(summary(100 + 7 * DAY)?["eligible_events"], 0);
    Ok(())
}

#[test]
fn late_resolutions_do_not_cross_the_training_cutoff() {
    let mut rows:Vec<_>=(1..=10).map(|i|json!({"decision_v":1,"sid":i.to_string(),"session":i.to_string(),"at":i*10,
 "decision":{"key":["agent","debug","search",0,"none",0],"actual":"inspect","top":"inspect","reason":"ranked","seconds":10,"brier":0.2}})).collect();
    let hold = |rows: &[V]| {
        decisions::report(&Series::new(rows.iter().collect()), true)["holdout"].clone()
    };
    assert_eq!(hold(&rows)["roles"]["agent"]["opportunities"], 2);
    rows[8]["at"] = json!(1);
    assert_eq!(hold(&rows)["status"], "clock_reversal");
}

#[test]
fn selector_uses_only_earlier_resolved_outcomes() {
    let rows = |same_time: bool| {
        (0..50)
            .map(|i| {
                let (a, b) = if i % 2 == 0 {
                    ("search", "inspect")
                } else {
                    ("inspect", "search")
                };
                json!({"at":if same_time{1}else{i},"sid":"x","action":a,"forecast":{"next":b}})
            })
            .collect::<Vec<_>>()
    };
    let score = |r: &[V]| next_score(&Series::new(r.iter().collect()));
    let same = score(&rows(true));
    assert_eq!(same["selector"]["choices"]["model"], 0);
    let mut r = rows(false);
    let v = score(&r);
    // At t=20 the twentieth label has just arrived, so promotion waits until t=21.
    assert_eq!(v["selector"]["choices"]["model"], 28);
    assert_eq!(v["selector"]["graded"], v["evaluated"]);
    assert_eq!(v["hits"], 49);
    r[49]["action"] = json!("edit");
    assert_eq!(score(&r)["selector"]["choices"], v["selector"]["choices"]);
    r[48]["at"] = json!(0);
    assert_eq!(score(&r)["selector"]["status"], "clock_reversal");
}

#[test]
fn selector_respects_resets_and_prefers_stronger_baselines() {
    let rows: Vec<_> = (0..180)
        .map(|i| {
            json!({"at":i,"sid":if i%2==0{"a"}else{"b"},"reset":i==100,
       "action":"edit","forecast":{"next":"search"}})
        })
        .collect();
    let s = next_score(&Series::new(rows.iter().collect()));
    assert_eq!(s["selector"]["hits"], 177);
    assert_eq!(s["selector"]["choices"]["model"], 0);
    assert_eq!(s["hits"], 0);
    assert_eq!(s["state"], "collecting");
}

#[test]
fn snapshot_releases_reader_before_scoring_and_keeps_ingest_order() -> Result<()> {
    let db = isolated_store()?;
    let event = json!({"action":"search","sid":"fixture","assigned":true,"origin":"tool"});
    insert(&db, "codex", 20, event.clone(), false)?;
    insert(&db, "codex", 10, event.clone(), false)?;
    let (_, held) = snapshot(&db, b"p", 30, "--stats")?;
    assert!(db.is_autocommit());
    insert(&db, "codex", 21, event, false)?;
    assert_eq!(held.len(), 2);
    let (_, events) = collect(&db, b"p", 30, "--stats")?;
    assert_eq!(
        events.iter().map(|e| n(&e["at"])).collect::<Vec<_>>(),
        [20, 10, 21]
    );
    assert_eq!(events[1]["blind_break"], true);
    Ok(())
}

#[test]
fn tied_counts_cannot_clear_the_baseline_gate() {
    // Twenty small sessions win once each. One busy session loses twenty
    // times. The session estimate favors the model, but both hit 483/503.
    let mut events = Vec::new();
    for i in 0..503 {
        let sid = i.min(20).to_string();
        events.push(json!({"sid":sid,"reset":true,"at":2*i,"action":"inspect",
            "forecast":{"next":if i < 40 {"edit"} else {"inspect"}}}));
        events.push(json!({"sid":sid,"at":2*i+1,"action":if i < 20 {"edit"} else {"inspect"}}));
    }
    let score = next_score(&Series::new(events.iter().collect()));
    assert_eq!(score["accuracy"], score["baseline"]["repeat"]);
    assert_eq!(score["missing"], json!(["baseline"]));
    assert_eq!(score["state"], "collecting");
}

#[test]
fn workflow_never_crosses_hidden_or_unrelated_rows() {
    let r = json!({"origin":"request","sid":"a","session":"one","at":10,"workflow_v1":[2,6]});
    let mut op = json!({"origin":"tool","action":"attempt","sid":"a","session":"one","at":11,"outcome":"passed"});
    let other = json!({"origin":"runner","action":"check","sid":"b","session":"one","at":11,"outcome":"passed"});
    let first = workflow(&[&r, &other, &op]);
    assert_eq!(first["first_operations"], 1);
    assert_eq!(first["evidence"]["unknown"], 1);
    op["origin"] = json!("runner");
    op["action"] = json!("check");
    assert_eq!(workflow(&[&r, &op])["evidence"]["passed"], 1);
    for (key, val) in [
        ("linked", json!(true)),
        ("blind_break", json!(true)),
        ("session", json!("two")),
        ("omit", json!(["check"])),
        ("reset", json!(true)),
    ] {
        let mut skip = op.clone();
        skip[key] = val;
        assert_eq!(workflow(&[&r, &skip, &op])["first_operations"], 0);
    }
}

#[test]
fn followups_can_span_normal_turn_closure_but_never_a_blind_gap() {
    let request =
        json!({"sid":"s","session":"thread","at":1,"origin":"request","workflow_v1":[4,4]});
    let mut next = json!({"sid":"s","session":"thread","at":2,"origin":"request","workflow_v1":[4,4],"reset":true,"resumed":true,"boundary":"task"});
    assert_eq!(workflow(&[&request, &next])["followups"]["pairs"], 1);
    next["blind_break"] = json!(true);
    assert_eq!(workflow(&[&request, &next])["followups"]["pairs"], 0);
}

#[test]
fn repair_needs_verified_follow_up_even_without_options() {
    let mut rows = [
        json!({"sid":"s","session":"a","at":1,"origin":"runner","action":"check","profile":"go","outcome":"failed"}),
        json!({"sid":"s","session":"a","at":2,"origin":"tool","action":"edit","tracked":true}),
        json!({"sid":"s","session":"a","at":3,"origin":"runner","action":"check","profile":"go","outcome":"passed"}),
    ];
    let eval = |r: &[V]| {
        recovery::summary(&Series::new(r.iter().collect()))["repair"]["after_tracked_edit"].clone()
    };
    assert_eq!(eval(&rows)["passed"], 1);
    for (key, val) in [
        ("origin", json!("tool")),
        ("at", json!(302)),
        ("profile", json!("node")),
        ("blind_break", json!(true)),
        ("session", json!("b")),
    ] {
        let mut r = rows.clone();
        r[2][key] = val;
        assert_eq!(eval(&r)["unknown"], 1, "{key}");
    }
    rows[1]["tracked"] = json!(false);
    assert!(eval(&rows).is_null());
}

#[test]
fn timing_commits_before_the_read_and_distinguishes_abstention_from_missing() {
    let start = json!({"sid":"s","session":"s","origin":"runner","action":"check","profile":"node","outcome":"failed","at":10,"experiment":{"options":1}});
    for (delay, hits, key) in [
        (4, 1, "late"),
        (5, 1, "timely_matches"),
        (60, 1, "timely_matches"),
        (61, 1, "stale"),
        (6, 0, "wrong"),
        (301, 1, "interrupted"),
    ] {
        let read = json!({"sid":"s","session":"s","action":"inspect","at":10+delay,"experiment":{"read":[1,delay,hits]}});
        let r = recovery::summary(&Series::new(vec![&start, &read]));
        assert_eq!(r["timing"]["one_hint"][key], 1, "{key}");
        assert_eq!(r["sent"], 0);
    }
    let mut e = start;
    for (mask, same, key) in [
        (1, false, "unknown"),
        (3, false, "collisions_suppressed"),
        (3, true, "unknown"),
    ] {
        e["experiment"] = json!({"options":mask,"same_file":same});
        assert_eq!(
            recovery::summary(&Series::new(vec![&e]))["timing"]["one_hint"][key],
            1
        );
    }
}

#[test]
fn recovery_freezes_width_before_later_sessions_reverse_the_preference() {
    let mut events = Vec::new();
    for i in 0..50 {
        let sid = format!("s{i}");
        events.push(
            json!({"sid":sid,"session":sid,"origin":"runner","action":"check",
            "profile":"python","outcome":"failed","at":100*i,
            "experiment":{"options":3}}),
        );
        events.push(
            json!({"sid":sid,"session":sid,"action":"inspect","at":100*i+6,
            "experiment":{"read":[1,6,if i<34 {2} else {1}]}}),
        );
    }
    let report = recovery::summary(&Series::new(events.iter().collect()));
    let profile = &report["by_profile"]["python"];
    assert_eq!(profile["excluded_overlap"], 1);
    let width = &profile["evidence_width"];
    assert_eq!(width["support"], 34);
    assert_eq!(width["on_disagreement"], "prepared");
    assert_eq!(width["holdout"], json!({"one":15,"lost":15}));
    assert_eq!(report["automatic_promotion"], false);
}

#[test]
fn offers_are_counted_outside_blind_scoring() -> Result<()> {
    let db = isolated_store()?;
    let request = json!({"assigned":true,"session":"s","sid":"v1","origin":"request","action":"start","context_sent":true});
    let op = json!({"assigned":true,"session":"s","sid":"v1","origin":"tool","action":"inspect"});
    for (i, mut next) in [op.clone(), op.clone(), op.clone(), op.clone(), op.clone()]
        .into_iter()
        .enumerate()
    {
        let t = 1000 * i as i64 + 1;
        insert(&db, "codex", t, request.clone(), true)?;
        match i {
            1 => next["sid"] = json!("v2"),
            2 => next["linked"] = json!(true),
            3 => next["reset"] = json!(true),
            _ => {}
        }
        insert(&db, "codex", t + if i == 4 { 301 } else { 1 }, next, true)?;
        insert(&db, "codex", t + 302, op.clone(), true)?;
    }
    let (stats, blind) = collect(&db, b"p", 5000, "--stats")?;
    assert!(blind.is_empty());
    assert_eq!(
        stats["collection"]["codex"]["source_context"],
        json!({"offered":5,"unobserved":4,"first_operation":{"inspect":1},"observed_tools":{"inspect":1}})
    );
    Ok(())
}

#[test]
fn delivery_is_recent_project_local_and_separate_from_blind_scores() -> Result<()> {
    let db = isolated_store()?;
    for (host, origin, at) in [
        ("codex", "tool", 20),
        ("hermes", "request", 22),
        ("antigravity", "tool", 23),
        ("unknown-client", "tool", 30),
        ("claude", "tool", 41),
    ] {
        insert(
            &db,
            host,
            at,
            json!({"origin":origin,"action":"search","assigned":true}),
            true,
        )?;
    }
    assert_eq!(
        recent(&db, b"p", 40)?,
        json!({"codex":{"tool":true,"tools":1},"hermes":{"request":true,"requests":1},"antigravity":{"tool":true,"tools":1}})
    );
    assert_eq!(recent(&db, b"q", 40)?, json!({}));
    assert_eq!(recent(&db, b"p", 42 + 7 * DAY)?, json!({}));
    assert_eq!(report(&db, b"p", 40, "--summary")?["eligible_events"], 0);
    db.execute("DELETE FROM episodes", [])?;
    for i in 0..129 {
        if i >= 127 {
            assert_eq!(
                recent(&db, b"p", 40)?["codex"]["sample_full"] == true,
                i >= 128
            );
        }
        insert(
            &db,
            "codex",
            40,
            json!({"origin":"request","action":"start"}),
            false,
        )?;
    }
    assert_eq!(
        recent(&db, b"p", 40)?,
        json!({"codex":{"request":true,"requests":128,"sample_full":true}})
    );
    Ok(())
}

#[test]
fn weekly_context_offers_do_not_claim_savings() -> Result<()> {
    let db = isolated_store()?;
    insert(
        &db,
        "codex",
        5,
        json!({"assigned":true,"origin":"request","context_sent":true,"sid":"private","action":"start"}),
        true,
    )?;
    let r = report(&db, b"p", 10, "--summary")?;
    assert_eq!(r["by_host"]["codex"]["source_offers"], 1);
    assert_eq!(r["by_host"]["codex"]["requests"], 0);
    assert!(summary_text(&r).contains("savings unverified"));
    Ok(())
}

#[test]
fn weekly_evidence_is_scoped_bounded_and_separate_from_forecasts() -> Result<()> {
    let db = isolated_store()?;
    db.execute_batch("CREATE TABLE delivery(project BLOB,host TEXT,hour INTEGER,accepted INTEGER,rejected INTEGER)")?;
    for (project, host, hour) in [
        (b"p", "reuse:human", 1),
        (b"p", "reuse:codex", 168),
        (b"p", "reuse:PRIVATE", 168),
        (b"q", "reuse:codex", 168),
        (b"p", "reuse:codex", 0),
        (b"p", "reservation:denied", 168),
    ] {
        db.execute(
            "INSERT INTO delivery VALUES(?,?,?,1,0)",
            params![project, host, hour],
        )?;
    }
    for i in 1..=3 {
        for action in ["search", "inspect"] {
            insert(
                &db,
                "codex",
                i,
                json!({"action":action,"sid":i.to_string(),"origin":"tool","assigned":true}),
                false,
            )?;
        }
        let r = report(&db, b"p", 168 * 3600, "--summary")?;
        assert_eq!(r["by_host"]["codex"]["recurring"].is_object(), i == 3);
    }
    for (origin, exposed) in [("runner", false), ("runner", true), ("tool", false)] {
        insert(
            &db,
            "codex",
            8,
            json!({"action":"check","sid":"a","origin":origin,"assigned":true}),
            exposed,
        )?;
    }
    db.execute(
        "UPDATE episodes SET outcome='passed' WHERE action='check'",
        [],
    )?;
    let r = report(&db, b"p", 168 * 3600, "--summary")?;
    assert_eq!(r["coordination"]["shared_results"], 2);
    assert_eq!(r["coordination"]["denied_reservations"], 1);
    let h = &r["by_host"]["codex"];
    assert_eq!(h["checks"], json!({"passed":1,"failed":0}));
    assert_eq!(h["issued"], 0);
    assert_eq!(h["recurring"]["count"], 3);
    assert!(summary_text(&r).contains("search → inspect"));
    assert!(!r.to_string().contains("PRIVATE"));
    Ok(())
}

#[test]
fn shadow_pairs_exclude_legacy_and_invalid_challengers() {
    let mut row = json!({});
    let mut scores =
        json!({"ensemble_v1":[[true,false,true,false,false,true],false,true,false,[false,true]]});
    super::comparisons(&mut row, &scores);
    assert!(row.get("vote").is_none());
    scores["routing_v1"] = json!([[true, true], [false, "invalid"]]);
    super::comparisons(&mut row, &scores);
    assert!(row.get("vote").is_none());
    scores["routing_v1"] = json!([[true, true], [false, false]]);
    super::comparisons(&mut row, &scores);
    scores["ensemble_v1"][1] = json!(true);
    scores["ensemble_v1"][2] = json!(false);
    scores["routing_v1"] = json!([[false, true], [true, false]]);
    super::comparisons(&mut row, &scores);
    assert_eq!(
        row["vote"],
        json!({"graded":2,"hits":1,"wins":1,"losses":1,"changes":1,"exact_changes":1,"detected":1,"false_alarms":1})
    );
    assert_eq!(row["run"]["false_alarms"], 0);
    assert_eq!(row["selected"]["graded"], 4);
    assert_eq!(row["experts"]["neural"]["wins"], 3);
}

#[test]
fn delivery_requires_ordered_evidence_in_one_stream() -> Result<()> {
    for (session, scope, reset, linked, time, matched) in [
        ("a", "rev", false, false, 11, true),
        ("b", "rev", false, false, 11, false),
        ("a", "other", false, false, 11, false),
        ("a", "rev", true, false, 11, false),
        ("a", "rev", false, true, 11, false),
        ("a", "rev", false, false, 9, false),
        ("a", "rev", false, false, 3611, false),
    ] {
        let db = isolated_store()?;
        insert(
            &db,
            "codex",
            10,
            json!({"origin":"request","session":"a","sid":"rev","assigned":true}),
            true,
        )?;
        for _ in 0..2 {
            insert(
                &db,
                "codex",
                time,
                json!({"origin":"tool","session":session,"sid":scope,"assigned":true,"reset":reset,"linked":linked}),
                true,
            )?;
        }
        let report = recent(&db, b"p", 4000)?;
        assert_eq!(n(&report["codex"]["matched_requests"]), i64::from(matched));
        assert!(!report.to_string().contains("rev"));
    }
    Ok(())
}
