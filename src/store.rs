//! Compatibility with the existing private SQLite stores. Unknown schemas stay untouched.
pub(crate) mod prediction;
use crate::Result;
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::{
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
#[derive(PartialEq, Eq)]
pub struct Scope {
    pub root: PathBuf,
    pub project: String,
    pub tree: String,
    pub branch: String,
    pub head: String,
}
pub fn now() -> Result<f64> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs_f64())
}
pub fn git_command(dir: &Path) -> Command {
    // Skip the developer-tool launcher only when the system installation is
    // trusted end-to-end. Never resolve an agent's Git from the project's PATH.
    static GIT: std::sync::LazyLock<&'static str> = std::sync::LazyLock::new(|| {
        const SYSTEM: &str = "/usr/bin/git";
        const CLT: &str = "/Library/Developer/CommandLineTools/usr/bin/git";
        let tool = Path::new(CLT);
        if !cfg!(target_os = "macos")
            || Path::new("/var/db/xcode_select_link")
                .symlink_metadata()
                .is_ok()
        {
            return SYSTEM;
        }
        if tool.ancestors().all(|p| {
            p.symlink_metadata().is_ok_and(|m| {
                m.uid() == 0
                    && m.mode() & 0o022 == 0
                    && if p == tool {
                        m.is_file() && m.mode() & 0o111 == 0o111
                    } else {
                        m.is_dir()
                    }
            })
        }) {
            CLT
        } else {
            SYSTEM
        }
    });
    let mut cmd = Command::new(*GIT);
    cmd.env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LC_ALL", "C")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_TERMINAL_PROMPT", "0")
        .current_dir(dir)
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "commit.gpgsign=false",
        ]);
    cmd
}
pub fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut cmd = git_command(dir);
    cmd.args(args);
    let out = crate::execute(cmd, Duration::from_secs(6))?;
    if out.code != 0 {
        return Err("git failed".into());
    }
    Ok(String::from_utf8(out.stdout)?
        .trim_end_matches('\n')
        .to_owned())
}
// Match json.dumps(tuple), including surrogate pairs in non-ASCII identities.
pub fn packed(parts: &[&str]) -> Result<String> {
    Ok(crate::encoding::canonical(&serde_json::to_value(parts)?))
}
pub fn digest(parts: &[&str]) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(packed(parts)?)))
}
impl Scope {
    pub fn at(dir: &Path) -> Result<Self> {
        let text = git(
            dir,
            &[
                "rev-parse",
                "--path-format=absolute",
                "--show-toplevel",
                "--git-common-dir",
                "--git-dir",
                "HEAD",
                "--symbolic-full-name",
                "HEAD",
            ],
        ).map_err(|err| -> Box<dyn std::error::Error> {
            if git(dir,&["rev-parse","--show-toplevel"]).is_ok()
                && let Ok(branch)=git(dir,&["symbolic-ref","-q","HEAD"])
                && branch.starts_with("refs/heads/")
                && git(dir,&["show-ref","--verify",&branch]).is_err() {
                return "No commit found on this branch. Create a first commit or switch to a branch with history.".into()
            }
            err
        })?;
        let fields: Vec<_> = text.lines().collect();
        let [root, common, checkout, head, reference] = fields.as_slice() else {
            return Err("git identity".into());
        };
        let id = |s: &str| -> Result<String> {
            digest(&[Path::new(s).canonicalize()?.to_str().ok_or("git path")?])
        };
        Ok(Self {
            root: Path::new(root).canonicalize()?,
            project: id(common)?,
            tree: id(checkout)?,
            head: head.to_string(),
            branch: if *reference == "HEAD" {
                String::new()
            } else {
                reference
                    .strip_prefix("refs/heads/")
                    .ok_or("ambiguous branch")?
                    .to_owned()
            },
        })
    }
}
pub fn canonical_repo_root(dir: &Path) -> Result<PathBuf> {
    let text = git(
        dir,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ],
    )?;
    let fields: Vec<_> = text.lines().collect();
    let [top, git_dir, common_dir] = fields.as_slice() else {
        return Err("git identity".into());
    };
    let top_canon = Path::new(top).canonicalize()?;
    let git_canon = Path::new(git_dir).canonicalize()?;
    let common_canon = Path::new(common_dir).canonicalize()?;
    if git_canon == common_canon {
        return Ok(top_canon);
    }
    if common_canon.file_name().and_then(|s| s.to_str()) == Some(".git")
        && let Some(parent) = common_canon.parent()
    {
        return Ok(parent.to_owned());
    }
    Ok(top_canon)
}
pub fn uid() -> u32 {
    rustix::process::getuid().as_raw()
}
pub fn open(home: &Path, name: &str, owner: u32) -> Result<Connection> {
    let dir = home.join(name);
    use std::fs::{DirBuilder, OpenOptions};
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let path = dir.join("state.sqlite");
    for folder in [home, dir.as_path()] {
        if !folder.try_exists()? {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(folder)?;
        }
        let meta = folder.symlink_metadata()?;
        if !meta.is_dir()
            || meta.uid() != owner
            || meta.mode() & (if folder == home { 0o022 } else { 0o077 }) != 0
        {
            return Err("private directory required".into());
        }
    }
    if !path.try_exists()? {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
        {
            Ok(_) => (),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e.into()),
        }
    }
    let m = path.symlink_metadata()?;
    if !m.is_file() || m.nlink() != 1 || m.uid() != owner || m.mode() & 0o077 != 0 {
        return Err("private storage required".into());
    }
    if name == "predict" {
        prediction::usage(home, owner)?;
    }
    let mut db = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    db.busy_timeout(Duration::from_millis(if name == "live" { 650 } else { 20 }))?;
    db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA temp_store=MEMORY;")?;
    if name == "predict" {
        db.execute_batch("PRAGMA cache_spill=OFF;PRAGMA secure_delete=ON;")?;
        if db.query_row("PRAGMA journal_mode", [], |r| r.get::<_, String>(0))? != "delete"
            || db.query_row("PRAGMA page_size", [], |r| r.get::<_, i64>(0))? != 4096
            || db.query_row("PRAGMA max_page_count=12288", [], |r| r.get::<_, i64>(0))? != 12288
        {
            return Err("unbounded store".into());
        }
    }
    migrate(&mut db, name)?;
    Ok(db)
}

fn migrate(db: &mut Connection, name: &str) -> Result<()> {
    let expected = if name == "live" { 2 } else { 1 };
    let version =
        |conn: &Connection| conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i32>(0));
    let missing_trigger = name == "live" && !db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND name='expire_failure')",
        [], |r| r.get::<_, bool>(0),
    )?;
    if version(db)? != expected || missing_trigger {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        match version(&tx)? {
            n if n == 0 || name == "live" && matches!(n, 1 | 2) => {
                if name == "live" && tx.table_exists(None, "jobs")? && !tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info('jobs') WHERE name='profile')",
                    [], |r| r.get::<_,bool>(0),
                )? {
                    tx.execute_batch("ALTER TABLE jobs ADD COLUMN profile TEXT DEFAULT 'python'")?;
                }
                let schema: serde_json::Value =
                    serde_json::from_str(include_str!("../resources/schema.json"))?;
                for stmt in schema[name].as_array().ok_or("schema")? {
                    tx.execute_batch(stmt.as_str().ok_or("SQL")?)?;
                }
                if name == "predict" && n == 0 {
                    prediction::configure(&tx, true)?;
                }
            }
            n if n == expected => (),
            _ => return Err("unsupported schema".into()),
        }
        tx.commit()?;
    }
    Ok(())
}
pub fn excluded(path: &str) -> bool {
    path.split('/').any(|part| {
        let x = part.to_ascii_lowercase();
        x.starts_with('.')
            || matches!(
                x.as_str(),
                "node_modules" | "vendor" | "build" | "dist" | "generated" | "target"
            )
            || [
                "credentials",
                "password",
                "secret",
                "private_key",
                ".min.",
                ".generated.",
            ]
            .iter()
            .any(|s| x.contains(s))
    })
}
pub fn simple(s: &str) -> bool {
    s.is_ascii()
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_+@() /.-".contains(&c))
}

pub fn mode(db: &Connection, project: &str) -> Result<String> {
    Ok(db
        .query_row("SELECT mode FROM config WHERE project=?", [project], |r| {
            r.get(0)
        })
        .optional()?
        .unwrap_or_else(|| "advisory".into()))
}
pub fn expire(tx: &rusqlite::Transaction<'_>, project: &str, at: f64, apply: bool) -> Result<i64> {
    let mut expired = 0_i64;
    for (table, filter) in [
        ("tasks", "1"),
        (
            "sessions",
            "NOT EXISTS (SELECT 1 FROM leases l WHERE l.project=sessions.project AND l.tree=sessions.tree AND l.owner=sessions.owner)",
        ),
        ("jobs", "1"),
    ] {
        let clause = format!("FROM {table} WHERE project=? AND seen<? AND {filter}");
        let values = params![project, at - 86400.];
        expired += if apply {
            tx.execute(&format!("DELETE {clause}"), values)? as i64
        } else {
            tx.query_row(&format!("SELECT count(*) {clause}"), values, |r| {
                r.get::<_, i64>(0)
            })?
        };
    }
    Ok(expired)
}

pub fn sweep(home: &Path, apply: bool) -> Result<serde_json::Value> {
    let scope = Scope::at(Path::new("."))?;
    let mut db = open(home, "live", uid())?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let at = now()?;
    if apply {
        tx.execute("UPDATE jobs SET state='abandoned',code=2 WHERE project=? AND state='running' AND seen<?",params![scope.project,at-10.])?;
    }
    let expired = expire(&tx, &scope.project, at, apply)?;
    tx.commit()?;
    Ok(
        serde_json::json!({"scope":"project_including_linked_worktrees","expired":expired,"removed":if apply{expired}else{0}}),
    )
}

/// Inspect an existing private store without creating it or running migrations.
pub fn read_only(home: &Path, name: &str) -> Result<Option<Connection>> {
    let folder = home.join(name);
    let path = folder.join("state.sqlite");

    if path.try_exists()? {
        for f in [home, folder.as_path(), path.as_path()] {
            let m = f.symlink_metadata()?;
            if m.uid() != uid()
                || m.mode() & (if f == home { 0o022 } else { 0o077 }) != 0
                || if f == path {
                    !m.is_file() || m.nlink() != 1
                } else {
                    !m.is_dir()
                }
            {
                return Err("private storage required".into());
            }
        }
        if name == "predict" {
            prediction::usage(home, uid())?;
        }
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(std::time::Duration::from_millis(if name == "live" {
            650
        } else {
            100
        }))?;
        db.execute_batch(
            "PRAGMA trusted_schema=OFF;PRAGMA query_only=ON;PRAGMA temp_store=MEMORY;",
        )?;
        if db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))?
            > if name == "live" { 2 } else { 1 }
        {
            return Err("unknown database version".into());
        }
        return Ok(Some(db));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
