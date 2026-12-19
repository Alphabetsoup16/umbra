use super::*;

#[test]
fn failed_upgrade_is_atomic_and_retry_preserves_the_old_job() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch(
        "PRAGMA user_version=1;
        CREATE TABLE jobs(id INTEGER PRIMARY KEY,state,key);
        INSERT INTO jobs VALUES(1,'passed','old');
        CREATE TABLE active(blocker);",
    )?;
    // The conflicting index name forces failure after ALTER TABLE.
    let err = migrate(&mut db, "live").unwrap_err();
    assert!(err.to_string().contains("active"));
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))?,
        1
    );
    assert!(db.prepare("SELECT profile FROM jobs").is_err());
    assert!(!db.table_exists(None, "leases")?);
    db.execute_batch("DROP TABLE active")?;
    for _ in 0..2 {
        migrate(&mut db, "live")?;
        assert_eq!(
            db.query_row(
                "SELECT profile FROM jobs WHERE state='passed' AND key='old'",
                [],
                |r| r.get::<_, String>(0)
            )?,
            "python"
        );
    }
    Ok(())
}

#[test]
fn unsupported_versions_remain_untouched() -> Result<()> {
    for name in ["live", "predict"] {
        for version in [3, 4, 100, i32::MAX] {
            let mut db = Connection::open_in_memory()?;
            db.pragma_update(None, "user_version", version)?;
            assert!(migrate(&mut db, name).is_err());
            assert_eq!(
                db.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0))?,
                version
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM sqlite_master", [], |r| r
                    .get::<_, i32>(0))?,
                0
            );
        }
    }
    Ok(())
}
