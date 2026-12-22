use super::*;
use crate::predict::reports::isolated_store as memory;
fn latest(db: &Connection) -> Result<V> {
    let raw: String = db.query_row(
        "SELECT scores FROM episodes ORDER BY rowid DESC LIMIT 1",
        [],
        |r| r.get(0),
    )?;
    Ok(serde_json::from_str(&raw)?)
}
#[test]
fn risk_and_recovery_only_grade_observed_reads() -> Result<()> {
    let db = memory()?;
    let mut f = Frame {
        db: &db,
        project: b"test",
        scope: b"fixture",
        host: "hermes",
        t: 2000,
    };
    let edit = json!({
        "action": "edit",
        "edits": ["a"],
        "current": ["a","blob"],
        "profile": "python",
        "window": {"key": "b",
        "digest": "blob",
        "size": 20,
        "us": 2}
    });
    f.step("actor", &edit, false)?;
    assert_eq!(latest(&db)?["v3"]["experiment"]["issued"], false);
    f.t += 1;
    f.step(
        "",
        &json!({"action":"check","outcome":"failed","profile":"python","target":"a"}),
        false,
    )?;
    let v = latest(&db)?;
    assert_eq!(v["v3"]["experiment"]["options"], 3);
    assert_eq!(v["v3"]["experiment"]["check"]["failed"], 1);
    assert_eq!(v["next"], json!([[1, 0, 1]]));
    f.t += 1;
    f.step("actor", &json!({"action":"search"}), false)?;
    f.t += 1;
    f.step("actor", &json!({"action":"inspect","target":"b"}), false)?;
    assert_eq!(latest(&db)?["v3"]["experiment"]["read"], json!([2, 2, 2]));
    Ok(())
}
#[test]
fn ambiguous_check_and_exposure_do_not_train() -> Result<()> {
    let db = memory()?;
    let f = Frame {
        db: &db,
        project: b"test",
        scope: b"fixture",
        host: "codex",
        t: 2000,
    };
    for actor in ["a", "b"] {
        f.step(actor, &json!({"action":"search"}), false)?;
    }
    assert!(f.step("", &json!({"action":"check"}), false)?.is_none());
    db.execute(
        "UPDATE streams SET body=json_set(body,'$.exposed',json('true'))",
        [],
    )?;
    f.step("a", &json!({"action":"edit","edits":["x"]}), false)?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM patterns", [], |r| r.get::<_, i64>(0))?,
        0
    );
    assert_eq!(latest(&db)?["v3"]["decision"], V::Null);
    Ok(())
}
#[test]
fn replay_relearns_branches_without_live_records() -> Result<()> {
    let db = memory()?;
    for i in 0..4 {
        for (index, action) in ["search", "inspect", "edit", "check"]
            .into_iter()
            .enumerate()
        {
            let candidate = replay(
                &db,
                &json!({
                    "sid": "test",
                    "host": "codex",
                    "at": 500+i*10+index,
                    "action": action,
                    "reset": index==0,
                    "needs": [],
                    "refs": [],
                    "edits": [],
                    "omit": []
                }),
            )?;
            if index == 0 && i == 3 {
                assert_eq!(candidate["cold"], json!([["inspect", "edit", "check"]]));
                assert_eq!(candidate["candidate"]["next"], "inspect");
            }
        }
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM episodes", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}
#[test]
fn delayed_links_and_batch_delivery_use_an_isolated_home() -> Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    let home = std::env::temp_dir()
        .canonicalize()?
        .join(format!("umbra-learning-{}", crate::recovery::uuid()?));
    std::fs::DirBuilder::new().mode(0o700).create(&home)?;
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(home.clone());
    let scope = Scope {
        root: home.clone(),
        tree: "checkout".into(),
        project: "secret-project".into(),
        branch: "main".into(),
        head: "head".into(),
    };
    let run = |host, event, payload: V| {
        observe(
            &home,
            &home,
            "test",
            &scope,
            host,
            "secret-session",
            event,
            &payload,
            &V::Null,
            &V::Null,
        )
    };
    let db = store::open(&home, "predict", store::uid())?;
    db.execute_batch("CREATE TABLE link_boundary(id INTEGER PRIMARY KEY, at INTEGER); INSERT INTO link_boundary VALUES(1,42)")?;
    let good = json!({"id":1,"source":"observed","state":"passed","exit":0,"tests":2,"skipped":0,"profile":"go"});
    let mixed = json!({"results":[good,good,{"id":2,"source":"observed","state":"failed","exit":1,"profile":"node"},
       {"id":3,"source":"executed","state":"failed","exit":1,"profile":"node"},
       {"id":4,"source":"observed","state":"passed","exit":0,"tests":0,"skipped":0,"profile":"go"}]});
    for mode in ["off", "test"] {
        denied(&home, &home, mode, &scope)?;
        reuse(&home, &home, mode, &scope, "codex", &mixed)?;
    }
    db.execute("UPDATE meta SET paused=1", [])?;
    denied(&home, &home, "test", &scope)?;
    assert_eq!(
        db.query_row(
            "SELECT sum(accepted) FROM delivery WHERE host='reservation:denied'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    reuse(&home, &home, "test", &scope, "codex", &good)?;
    db.execute("UPDATE meta SET paused=0", [])?;
    assert_eq!(
        db.query_row("SELECT count(*) FROM episodes", [], |r| r.get::<_, i64>(0))?,
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT accepted,rejected FROM delivery WHERE host='reuse:codex'",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        )?,
        (1, 1)
    );
    for at in [42, 43] {
        run(
            "codex",
            "signal",
            json!({"signal":"search","linked":"explain why tests fail. read-only","linkedAt":at,"linkedComplete":true}),
        )?;
    }
    assert_eq!(
        db.query_row("SELECT count(*) FROM episodes", [], |r| r.get::<_, i64>(0))?,
        1
    );
    let v = latest(&db)?;
    assert_eq!(v["v3"]["linked"], true);
    assert_eq!(
        v["v3"]["preferences"],
        json!([["instruction", "read_only"]])
    );
    assert_eq!(v["v3"]["omit"], json!(["edit"]));
    assert_eq!(v["v3"]["intent"], "verify");
    run(
        "antigravity",
        "PreInvocation",
        json!({"prompt":"fix secret-value. avoid new dependencies"}),
    )?;
    run(
        "antigravity",
        "PreInvocation",
        json!({"prompt":"find secret-value"}),
    )?;
    assert_eq!(latest(&db)?["v3"]["intent"], "debug");
    run(
        "hermes",
        "UserPromptSubmit",
        json!({"prompt":"implement secret-value"}),
    )?;
    let t = store::now()? as i64;
    // A delayed batch must retain newer observations from other hosts.
    for table in ["streams", "episodes"] {
        db.execute(
            &format!("UPDATE {table} SET seen=? WHERE host='hermes'"),
            [t - 120],
        )?;
    }
    run(
        "hermes",
        "Stop",
        json!({"signals":[[t-60,"search"],[t,"inspect"],[t+100,"attempt"]]}),
    )?;
    for table in ["streams", "episodes"] {
        let count: i64 = db.query_row(
            &format!("SELECT count(*) FROM {table} WHERE host='codex'"),
            [],
            |r| r.get(0),
        )?;
        assert_eq!(count, 1, "{table}");
    }
    assert_eq!(
        db.query_row(
            "SELECT sum(accepted),sum(rejected) FROM delivery WHERE host='hermes'",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
        )?,
        (3, 1)
    );
    run(
        "hermes",
        "UserPromptSubmit",
        json!({"prompt":"verify secret-value"}),
    )?;
    assert_eq!(latest(&db)?["v3"]["follow"]["actual"], "verify");
    assert_eq!(latest(&db)?["v3"]["decision"]["key"][0], "request");
    assert!(replay(&db, &json!({})).is_err());
    run(
        "human",
        "UserPromptSubmit",
        json!({"prompt":"Find the secret-value"}),
    )?;
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM episodes WHERE host='human'",
            [],
            |r| r.get::<_, i64>(0)
        )?,
        1
    );
    // Without Stop, only a marked first invocation after a concrete operation
    // may replace the previous goal. Tool callbacks cannot create a request.
    let invoke = || {
        run(
            "antigravity",
            "PreInvocation",
            json!({"first":true,"prompt":"New task: review secret-value"}),
        )
    };
    invoke()?;
    assert_eq!(latest(&db)?["v3"]["origin"], "request");
    assert_ne!(latest(&db)?["v3"]["boundary"], "task");
    run("antigravity", "signal", json!({"signal":"search"}))?;
    assert_eq!(latest(&db)?["v3"]["route"], "native");
    run(
        "antigravity",
        "PreInvocation",
        json!({"prompt":"New task: review secret-value"}),
    )?;
    assert_eq!(latest(&db)?["v3"]["origin"], "tool");
    invoke()?;
    let first = latest(&db)?;
    assert_eq!(first["v3"]["boundary"], "task");
    assert_eq!(first["v3"]["route"], "PreInvocation");
    invoke()?;
    assert_eq!(latest(&db)?, first);

    // A stale or repeated Hermes Stop cannot append signals to a closed turn.
    let stop = || run("hermes", "Stop", json!({"signals":[[t,"inspect"]]}));
    stop()?;
    let n = || {
        db.query_row(
            "SELECT count(*) FROM episodes WHERE host='hermes'",
            [],
            |row| row.get::<_, i64>(0),
        )
    };
    let closed = n()?;
    stop()?;
    assert_eq!(n()?, closed);
    run(
        "hermes",
        "SessionStart",
        json!({"prompt":"Find secret-value"}),
    )?;
    let now = store::now()? as i64;
    run("hermes", "Stop", json!({"signals":[[now-60,"search"]]}))?;
    assert_eq!(n()?, closed + 1);
    run("hermes", "Stop", json!({"signals":[[now,"search"]]}))?;
    assert_eq!(n()?, closed + 2);
    assert_eq!(latest(&db)?["v3"]["route"], "batch");
    let bytes = std::fs::read(home.join("predict/state.sqlite"))?;
    assert!(!String::from_utf8_lossy(&bytes).contains("secret-"));
    Ok(())
}
#[test]
fn bounded_retention_and_late_delivery() -> Result<()> {
    let db = memory()?;
    let f = Frame {
        db: &db,
        host: "codex",
        project: b"test",
        scope: b"fixture",
        t: 200 * DAY,
    };
    f.step("actor", &json!({"action":"search"}), false)?;
    assert!(
        f.step("actor", &json!({"action":"search"}), false)?
            .is_none()
    );
    let later = Frame {
        t: f.t + 91 * DAY,
        ..f
    };
    assert!(
        later
            .step("actor", &json!({"action":"inspect"}), false)?
            .is_some()
    );
    later.trim()?;
    assert!(f.step("actor", &json!({"action":"edit"}), false)?.is_none());
    assert_eq!(
        db.query_row("SELECT count(*) FROM episodes", [], |r| r.get::<_, i64>(0))?,
        1
    );
    Ok(())
}

#[test]
fn in_flight_upgrade_preserves_operation_deduplication() -> Result<()> {
    let db = memory()?;
    // Legacy keyed BLAKE2b digest for this inspect signal and project salt.
    let legacy = json!({"last":"f4e4ce771e1c03b4ac48c50b2abfe0ef","closed":false,"omit":[]});
    let f = Frame {
        db: &db,
        project: b"test",
        scope: b"fixture",
        host: "codex",
        t: 2000,
    };
    db.execute(
        "INSERT INTO streams VALUES (?,?,?,?,?,?)",
        params![
            f.project,
            f.scope,
            "actor",
            f.host,
            f.t - 1,
            legacy.to_string()
        ],
    )?;
    assert!(
        f.step(
            "actor",
            &json!({"action":"inspect","needs":[],"edits":[],"refs":[],"preferences":[]}),
            false
        )?
        .is_none()
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM episodes", [], |r| r.get::<_, i64>(0))?,
        0
    );
    Ok(())
}

#[test]
fn tool_targets_and_turn_boundaries_are_observed_not_inferred() -> Result<()> {
    let db = memory()?;
    let f = Frame {
        db: &db,
        project: b"test",
        scope: b"fixture",
        host: "codex",
        t: 100,
    };
    f.step(
        "a",
        &json!({"action":"inspect","refs":[["candidate",""]]}),
        false,
    )?;
    assert!(latest(&db)?["v3"]["observed"].is_null());
    for key in ["a", "b"] {
        f.step("a", &json!({"action":"inspect","target":key}), false)?;
        assert_eq!(latest(&db)?["v3"]["observed"], json!([key]));
    }
    f.step("a", &json!({"action":"stop"}), false)?;
    f.step("a", &json!({"action":"search"}), false)?;
    assert_eq!(latest(&db)?["v3"]["reset"], true);
    let unknown = id(b"test", &["unassigned", "codex"])?;
    for key in ["a", "b"] {
        f.step(
            &unknown,
            &json!({"action":"edit","current":[key,"blob"]}),
            false,
        )?;
    }
    let body: String = db.query_row("SELECT body FROM streams WHERE actor=?", [unknown], |r| {
        r.get(0)
    })?;
    assert_eq!(serde_json::from_str::<V>(&body)?["last_edit"], json!([]));
    Ok(())
}

#[test]
fn only_a_matching_profile_resolves_the_check_gap() -> Result<()> {
    let db = memory()?;
    let f = Frame {
        db: &db,
        project: b"test",
        scope: b"fixture",
        host: "codex",
        t: 100,
    };
    for (actor, profile) in [("a", ""), ("b", "go")] {
        f.step(actor, &json!({"action":"edit","profile":profile}), false)?;
        for checked in ["node", "go"] {
            f.step(
                actor,
                &json!({"action":"check","outcome":"passed","profile":checked}),
                false,
            )?;
            let raw: String =
                db.query_row("SELECT body FROM streams WHERE actor=?", [actor], |r| {
                    r.get(0)
                })?;
            let st: V = serde_json::from_str(&raw)?;
            assert_eq!(has(&st["gaps"], "check"), profile != checked);
            assert_eq!(st["observed_check"] == "passed", profile == checked);
        }
    }
    Ok(())
}

#[test]
fn exposure_is_turn_scoped_across_revisions_only() -> Result<()> {
    let db = memory()?;
    let mut frame = Frame {
        db: &db,
        project: b"p",
        scope: b"base",
        host: "codex",
        t: 5000,
    };
    let read = json!({"action":"inspect","origin":"tool","worktree":"one"});
    frame.step("a", &read, false)?;
    db.execute(
        "UPDATE streams SET body=json_set(body,'$.exposed',json('true'))",
        [],
    )?;
    let exposed = || {
        db.query_row(
            "SELECT exposed FROM episodes ORDER BY rowid DESC LIMIT 1",
            [],
            |r| r.get::<_, bool>(0),
        )
    };
    frame.t += 5;
    frame.scope = b"related";
    frame.step("a", &json!({"action":"inspect","worktree":"two"}), false)?;
    assert!(!exposed()?);
    frame.scope = b"commit";
    frame.step("other", &read, false)?;
    assert!(!exposed()?);
    frame.step("a", &read, false)?;
    assert!(exposed()?);
    frame.t += 5;
    frame.scope = b"branch";
    frame.step("a", &read, false)?;
    assert!(exposed()?);
    frame.t += 5;
    frame.scope = b"base";
    frame.step("a", &read, false)?;
    assert!(exposed()?);
    frame.scope = b"new-commit";
    frame.step("a", &json!({"action":"stop","worktree":"one"}), false)?;
    frame.scope = b"branch";
    frame.t += 5;
    frame.step("a", &read, false)?;
    assert!(!exposed()?);
    db.execute(
        "UPDATE streams SET body=json_set(body,'$.exposed',json('true'))",
        [],
    )?;
    frame.t += 3601;
    frame.scope = b"expired";
    frame.step("a", &read, false)?;
    assert!(!exposed()?);
    Ok(())
}

#[test]
fn late_learning_merges_without_leaking_future_evidence() -> Result<()> {
    let db = memory()?;
    let now = Frame {
        db: &db,
        project: b"test",
        scope: b"fixture",
        host: "hermes",
        t: 200 * DAY,
    };
    let earlier = Frame {
        t: now.t - 10,
        ..now
    };
    now.learn("locate", "search", "inspect")?;
    assert!(earlier.counts("locate", "search")?.is_empty());
    earlier.learn("locate", "search", "inspect")?;
    assert!(earlier.counts("locate", "search")?.is_empty());
    assert!(now.counts("locate", "search")?["inspect"] > 1.99);
    Ok(())
}
