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
        json!({"sid":"s","session":"s","action":"check","profile":"go","outcome":"failed","at":1,"experiment":{"options":3,"same_file":true}}),
        json!({"sid":"s","session":"s","action":"inspect","at":9,"experiment":{"read":[1,8,3]}}),
        json!({"sid":"s","session":"s","action":"check","profile":"go","outcome":"failed","at":12,"experiment":{"options":1}}),
        json!({"sid":"s","session":"s","action":"inspect","at":20,"reset":true,"experiment":{"read":[1,8,1]}}),
    ];
    let r = recovery::summary(&Series::new(rows.iter().collect()));
    assert_eq!(r["counts"]["graded"], 1);
    assert_eq!(r["counts"]["ungraded"], 1);
    assert_eq!(r["next_step_recheck"]["inspect"]["failed"], 1);
    assert_eq!(r["sent"], 0);
}
