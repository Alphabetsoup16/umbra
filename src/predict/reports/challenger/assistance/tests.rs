use super::*;

fn step(at: i64, action: &str) -> V {
    let origin = match action {
        "check" => "runner",
        "request" => "request",
        _ => "tool",
    };
    json!({"at":at,"sid":"s","session":"a","assigned":true,"origin":origin,"action":action,"intent":"debug","profile":"node","outcome":"failed"})
}
fn report(rows: &[V], cut: usize) -> V {
    let mut replay = Replay::default();
    for (i, row) in rows.iter().enumerate() {
        replay.record(row, i < cut)
    }
    replay.report()
}
fn file(at: i64, action: &str, key: &str) -> V {
    let mut e = step(at, action);
    e["tracked"] = json!(true);
    e[if action == "edit" {
        "edits"
    } else {
        "observed"
    }] = json!([key.repeat(32)]);
    e
}

#[test]
fn attention_uses_only_prior_work_and_requires_direct_outcomes() {
    let mut rows = vec![];
    for i in 0..20 {
        let mut end = step(3, "request");
        end["reset"] = json!(true);
        let edited = !(6..14).contains(&i);
        end["follow"] = json!({"actual":if edited{"verify"}else{"review"},"baseline":"review","delay":1,"redirect":false});
        match i {
            15 => end["linked"] = json!(true),
            16 => end["action"] = json!("correction"),
            17 => end["blind_break"] = json!(true),
            18 => end["follow"]["delay"] = json!(1801),
            19 => end["follow"]["redirect"] = json!(true),
            _ => {}
        }
        for mut row in [
            step(1, "request"),
            step(2, if edited { "edit" } else { "search" }),
            end,
        ] {
            row["sid"] = json!(format!("s{i}"));
            row["session"] = json!(format!("a{i}"));
            rows.push(row)
        }
    }
    let a = report(&rows, 42);
    let attention = &a["signals"]["attention"];
    assert_eq!(attention["eligible"], 1);
    assert_eq!(attention["objective_hits"], 0);
    assert_eq!(attention["objective_disagreements"], 1);
    assert_eq!(attention["context_hits"], 1);
    assert_eq!(attention["wins"], 1);
    assert_eq!(attention["recorded_baseline_hits"], 0);
    rows[44]["follow"]["actual"] = json!("review");
    assert_eq!(report(&rows, 42)["signals"]["attention"]["losses"], 1);
    assert_eq!(report(&rows, 0)["signals"]["attention"]["matched"], 0);
}
#[test]
fn repeats_require_same_profile_and_future_outcome() {
    let mut rows = vec![
        step(0, "check"),
        step(1, "check"),
        step(2, "edit"),
        step(3, "check"),
        step(4, "check"),
    ];
    rows[4]["outcome"] = json!("passed");
    let p = report(&rows, 0)["signals"]["progress"].clone();
    assert_eq!(p["without_edit"]["failed_again"], 1);
    assert_eq!(p["after_edit"]["recovered"], 1);
    assert_eq!(p["false_alarms_avoided"], 1);
    for (k, v) in [
        ("profile", json!("go")),
        ("outcome", json!("inconclusive")),
        ("origin", json!("tool")),
        ("linked", json!(true)),
        ("at", json!(304)),
    ] {
        let mut invalid = rows.clone();
        invalid[3][k] = v;
        let p = &report(&invalid, 0)["signals"]["progress"];
        assert_eq!(p["without_edit"]["unresolved"], 1, "{k}");
        assert_eq!(p["warnings_avoided"], 0, "{k}");
    }
    // Interleaving another stream cannot erase the first stream's pending
    // forecast. Its own next verified check is the pass at index 4.
    let mut mixed = rows.clone();
    mixed[3]["sid"] = json!("elsewhere");
    let other = report(&mixed, 0);
    assert_eq!(other["signals"]["progress"]["without_edit"]["recovered"], 1);
    assert_eq!(other["signals"]["progress"]["after_edit"]["issued"], 0);
    rows.splice(2..3, (0..8).map(|_| step(2, "inspect")));
    assert_eq!(
        report(&rows, 0)["signals"]["progress"]["without_edit"]["unresolved"],
        1
    );
}
#[test]
fn reduction_scores_removed_errors_and_sacrificed_hits_without_retraining() {
    let mut rows = vec![];
    for i in 0..24 {
        let mut request = step(0, "request");
        if i == 23 {
            request["omit"] = json!(["check"])
        }
        for mut row in [
            request,
            file(1, "edit", "a"),
            step(
                2,
                if i < 12 || i == 20 {
                    "attempt"
                } else {
                    "search"
                },
            ),
        ] {
            row["sid"] = json!(format!("s{i}"));
            row["session"] = json!(format!("t{i}"));
            rows.push(row)
        }
    }
    let a = report(&rows, 60);
    let reduced = &a["tracked_edit"]["reduction"];
    assert_eq!(reduced["withheld"], 3);
    assert_eq!(reduced["timely_lost"], 1);
    assert_eq!(reduced["incorrect_or_mistimed_removed"], 2);
    assert_eq!(reduced["net_delta"], 3);
    assert_eq!(a["tracked_edit"]["simulated_handoff"]["blocked"], 1);
    for i in 12..20 {
        rows[3 * i + 2]["action"] = json!("attempt")
    }
    assert_eq!(
        report(&rows, 60)["tracked_edit"]["reduction"]["withheld"],
        0
    );
}
#[test]
fn memory_is_bounded_scoped_and_equal_budget() {
    let mut rows = vec![
        step(0, "request"),
        file(1, "edit", "a"),
        file(2, "inspect", "b"),
        file(3, "inspect", "c"),
        file(4, "inspect", "a"),
    ];
    let mem = |v: &[V]| report(v, 0)["signals"]["residual_memory"].clone();
    assert_eq!(mem(&rows)["wins"], 1);
    assert!(!report(&rows, 0).to_string().contains(&"a".repeat(32)));
    rows[4] = file(4, "inspect", "b");
    assert_eq!(mem(&rows)["losses"], 1);
    for (k, v) in [
        ("blind_break", json!(true)),
        ("reset", json!(true)),
        ("resumed", json!(true)),
        ("linked", json!(true)),
        ("session", json!("other")),
        ("at", json!(1)),
        ("at", json!(304)),
    ] {
        let mut broken = rows.clone();
        broken[4][k] = v;
        assert_eq!(mem(&broken)["losses"], 0, "{k}");
    }
    let mut aged = rows.clone();
    aged[4]["at"] = json!(302);
    assert_eq!(mem(&aged)["stale_cutoffs"], 1);
    assert_eq!(mem(&aged)["losses"], 0);
    rows.insert(2, step(1, "edit"));
    assert_eq!(mem(&rows)["stale_cutoffs"], 3);
    assert_eq!(mem(&rows)["losses"], 0);
    rows.splice(2..3, (0..6).map(|_| step(1, "attempt")));
    assert_eq!(mem(&rows)["losses"], 0);
}
