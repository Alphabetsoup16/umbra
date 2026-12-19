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
            _ => f.t += 31,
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
