//! Predict disk budget and opt-in state. Storage never depends on a scoring decision.
use super::*;
pub(crate) const CAP: u64 = 128 * 1024 * 1024;
pub fn usage(home: &Path, owner: u32) -> Result<u64> {
    let mut size = 0;
    for item in home.join("predict").read_dir()? {
        let p = item?.path();
        let m = match p.symlink_metadata() {
            Err(e)
                if e.kind() == std::io::ErrorKind::NotFound
                    && p.file_name().is_some_and(|n| n == "state.sqlite-journal") =>
            {
                continue;
            }
            result => result?,
        };
        if !matches!(
            p.file_name().and_then(|s| s.to_str()),
            Some("state.sqlite" | "state.sqlite-journal")
        ) || !m.is_file()
            || m.uid() != owner
            || m.mode() & 0o077 != 0
            || m.nlink() != 1
        {
            return Err("unsafe storage".into());
        }
        size += m.len().max(m.blocks() * 512);
        if size > CAP {
            return Err("budget".into());
        }
    }
    Ok(size)
}
pub(crate) fn configure(db: &Connection, on: bool) -> Result<()> {
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS assistance(id INTEGER PRIMARY KEY,enabled INTEGER)",
    )?;
    // Sparse index: existing databases pay the setup cost only on explicit activation.
    db.execute_batch(
        r#"CREATE INDEX IF NOT EXISTS assist_recent ON episodes(project,host,seen)
                        WHERE instr(scores,'"assist":')>0"#,
    )?;
    db.execute("INSERT OR REPLACE INTO assistance VALUES(1,?)", [on])?;
    Ok(())
}
