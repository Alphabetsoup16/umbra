//! Durable edit and checkpoint history. Never open DuckDB during normal use.
use crate::{
    Result,
    store::{open, uid},
};
use rusqlite::{Connection, params_from_iter, types::Value as Sql};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{BufRead, BufReader, Read},
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const TABLES: [&str; 2] = ["edit_provenance", "turn_checkpoints"];
const ROW_LIMIT: u64 = 8 * 1024 * 1024;

fn private_file(path: &Path, lock: bool) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .write(lock)
        .create(lock)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    let meta = f.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 || meta.uid() != uid() || meta.mode() & 0o022 != 0 {
        return Err("unsafe history input".into());
    }
    Ok(f)
}
pub fn lock(home: &Path, name: &str) -> Result<File> {
    let file = private_file(&home.join(name), true)?;
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10))
            }
            _ => return Err("history busy".into()),
        }
    }
}
struct Table<'a> {
    columns: Vec<String>,
    insert: rusqlite::Statement<'a>,
    verify: rusqlite::Statement<'a>,
}
impl<'a> Table<'a> {
    fn new(db: &'a Connection, name: &str) -> Result<Self> {
        let statement = db.prepare(&format!("SELECT * FROM {name} LIMIT 0"))?;
        let columns: Vec<_> = statement.column_names().map(str::to_owned).collect();
        if columns.first().map(String::as_str) != Some("id") {
            return Err("history schema".into());
        }
        let marks = vec!["?"; columns.len()].join(",");
        Ok(Self {
            columns,
            insert: db.prepare(&format!(
                "INSERT INTO {name} VALUES({marks}) ON CONFLICT(id) DO NOTHING"
            ))?,
            verify: db.prepare(&format!("SELECT * FROM {name} WHERE id=?"))?,
        })
    }
    fn values(&self, row: &Value, import: bool) -> Result<Vec<Sql>> {
        let object = row.as_object().ok_or("not a row")?;
        if import && object.len() != self.columns.len() {
            return Err("unrecognized legacy schema".into());
        }
        let mut values = Vec::with_capacity(self.columns.len());
        for key in &self.columns {
            let val = match (key.as_str(), object.get(key)) {
                ("step_idx" | "turn_num", Some(n)) => {
                    Sql::Integer(n.as_i64().ok_or("invalid number")?)
                }
                ("step_idx", None) if !import => Sql::Integer(-1),
                ("turn_num", None) if !import => Sql::Integer(0),
                (_, Some(Value::String(s))) => Sql::Text(s.clone()),
                (
                    "git_head" | "git_branch" | "hunk_headers" | "changed_files" | "prompt_excerpt"
                    | "transcript_path",
                    None,
                ) if !import => Sql::Text(String::new()),
                _ => return Err("invalid history column".into()),
            };
            values.push(val);
        }
        if object["id"] == "" || object["created_at"] == "" {
            return Err("missing history key".into());
        }
        Ok(values)
    }
    fn put(&mut self, values: &[Sql], import: bool) -> Result<bool> {
        let added = self.insert.execute(params_from_iter(values))? == 1;
        if import || !added {
            let matches = self.verify.query_row([&values[0]], |r| {
                for (i, expected) in values.iter().enumerate() {
                    if r.get::<_, Sql>(i)? != *expected {
                        return Ok(false);
                    }
                }
                Ok(true)
            })?;
            if !matches {
                return Err("conflicting history ID".into());
            }
        }
        Ok(added)
    }
}
fn lines(input: impl Read, mut visit: impl FnMut(Option<&[u8]>) -> Result<()>) -> Result<()> {
    let mut reader = BufReader::new(input);
    let mut row = Vec::new();
    loop {
        row.clear();
        let n = reader
            .by_ref()
            .take(ROW_LIMIT + 1)
            .read_until(b'\n', &mut row)?;
        if n == 0 {
            return Ok(());
        }
        if n as u64 > ROW_LIMIT {
            // Bound memory and consume only the remainder of this record.
            visit(None)?;
            if !row.ends_with(b"\n") {
                reader.skip_until(b'\n')?;
            }
            continue;
        }
        if !row.trim_ascii().is_empty() {
            visit(Some(&row))?;
        }
    }
}

pub fn drain(home: &Path) -> Result<(Connection, usize)> {
    let mut db = open(home, "history", uid())?;
    let _ingest = lock(home, ".ingest.flock")?;
    {
        let _writer = lock(home, ".history.flock")?;
        let spool = home.join("spool.jsonl");
        if spool.try_exists()? && private_file(&spool, false)?.metadata()?.len() > 0 {
            let mut sequence = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)?
                .as_millis();
            loop {
                let path = home.join(format!("spool.{}.{sequence}.jsonl", std::process::id()));
                if !path.try_exists()? {
                    fs::rename(spool, path)?;
                    break;
                }
                sequence += 1;
            }
        }
    }
    let batch = regex_lite::Regex::new(r"^spool\.[0-9]+\.[0-9]+\.jsonl$")?;
    let mut files = Vec::new();
    for entry in home.read_dir()? {
        let entry = entry?;
        if batch.is_match(&entry.file_name().to_string_lossy()) {
            files.push(entry.path());
        }
    }
    files.sort();
    let mut count = 0;
    for file in files {
        let input = private_file(&file, false)?;
        let initial = input.metadata()?;
        let tx = db.transaction()?;
        let mut tables = [Table::new(&tx, TABLES[0])?, Table::new(&tx, TABLES[1])?];
        let mut damaged = false;
        lines(input, |line| {
            let Some(row) = line.and_then(|b| serde_json::from_slice::<Value>(b).ok()) else {
                damaged = true;
                return Ok(());
            };
            let index = match row["type"].as_str() {
                Some("provenance") => 0,
                Some("checkpoint") => 1,
                _ => {
                    damaged = true;
                    return Ok(());
                }
            };
            let table = &mut tables[index];
            let Ok(values) = table.values(&row, false) else {
                damaged = true;
                return Ok(());
            };
            // Storage errors and conflicting IDs still roll back the batch.
            table.put(&values, false)?;
            count += 1;
            Ok(())
        })?;
        let current = file.symlink_metadata()?;
        if (current.dev(), current.ino(), current.len())
            != (initial.dev(), initial.ino(), initial.len())
        {
            return Err("spool changed".into());
        }
        drop(tables);
        tx.commit()?;
        if damaged {
            let dest = file.with_extension("jsonl.damaged");
            if dest.try_exists()? {
                return Err("preserve damaged spool".into());
            }
            fs::rename(file, dest)?;
        } else {
            fs::remove_file(file)?;
        }
    }
    Ok((db, count))
}

pub fn import(home: &Path) -> Result<Value> {
    let path = home.join("memory.duckdb");
    let original = private_file(&path, false)?;
    let prior = original.metadata()?;
    let mut db = open(home, "history", uid())?;
    let _ingest = lock(home, ".ingest.flock")?;
    let duck = [
        "/opt/homebrew/bin/duckdb",
        "/usr/local/bin/duckdb",
        "/usr/bin/duckdb",
    ]
    .into_iter()
    .find(|s| Path::new(s).is_file())
    .ok_or("missing DuckDB CLI")?;
    // One read-only source snapshot. Counts and rows use independent queries.
    let mut sql = String::from("BEGIN TRANSACTION;");
    for (i, name) in TABLES.iter().enumerate() {
        sql.push_str(&format!("SELECT {i} AS idx,count(*) AS expected FROM {name};
        SELECT {i} AS idx,to_json(t) AS payload FROM (SELECT * REPLACE (
        strftime(created_at,'%Y-%m-%dT%H:%M:%S.') ||
        CASE WHEN microsecond(created_at)%1000=0 THEN left(strftime(created_at,'%f'),3) ELSE strftime(created_at,'%f') END || 'Z' AS created_at)
        FROM {name}) AS t;"));
    }
    sql.push_str("COMMIT;");
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut tables = [Table::new(&tx, TABLES[0])?, Table::new(&tx, TABLES[1])?];
    let mut child = Command::new(duck)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", "/var/empty")
        .args([
            "-readonly",
            "-no-init",
            "-safe",
            "-batch",
            "-bail",
            "-jsonlines",
        ])
        .arg(path.as_os_str())
        .arg("-c")
        .arg(sql)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut expected = [None; 2];
    let mut seen = [0u64; 2];
    let mut added = [0u64; 2];
    let result = lines(child.stdout.take().ok_or("export pipe")?, |bytes| {
        let row: Value = serde_json::from_slice(bytes.ok_or("oversized history record")?)?;
        let i = row["idx"].as_u64().filter(|i| *i < 2).ok_or("table")? as usize;
        if let Some(n) = row["expected"].as_u64() {
            if expected[i].replace(n).is_some() {
                return Err("duplicate count".into());
            }
        } else {
            if seen[i] >= expected[i].ok_or("missing count")? {
                return Err("count mismatch".into());
            }
            let values = tables[i].values(&row["payload"], true)?;
            added[i] += u64::from(tables[i].put(&values, true)?);
            seen[i] += 1;
        }
        Ok(())
    });
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    result?;
    let after = path.symlink_metadata()?;
    if !status.success()
        || expected != seen.map(Some)
        || prior.ino() != after.ino()
        || prior.dev() != after.dev()
        || prior.len() != after.len()
        || prior.modified()? != after.modified()?
    {
        return Err("incomplete history export".into());
    }
    if tx.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? != "ok" {
        return Err("integrity check".into());
    }
    drop(tables);
    tx.commit()?;
    Ok(
        json!({"verified":{"edits":seen[0],"checkpoints":seen[1]},"inserted":{"edits":added[0],"checkpoints":added[1]},"source_retained":true}),
    )
}

fn rows(db: &Connection, sql: &str, params: impl rusqlite::Params) -> Result<Vec<Value>> {
    let mut statement = db.prepare(sql)?;
    let mut cursor = statement.query(params)?;
    let mut results = Vec::new();
    let mut bytes = 0;
    while let Some(row) = cursor.next()? {
        let mut object = json!({});
        for (i, name) in row.as_ref().column_names().enumerate() {
            object[name] = match row.get::<_, Sql>(i)? {
                Sql::Integer(n) => json!(n),
                Sql::Null => Value::Null,
                Sql::Text(s) => {
                    bytes += s.len();
                    Value::String(s)
                }
                _ => return Err("unexpected history type".into()),
            };
        }
        if bytes > 10 * 1024 * 1024 {
            return Err("narrow history query".into());
        }
        results.push(object);
    }
    Ok(results)
}

// Escape once per query instead of allocating lowercase copies of each row.
fn literal_pattern(term: &str) -> String {
    let mut pattern = String::with_capacity(term.len() + 2);
    pattern.push('%');
    for c in term.chars() {
        if matches!(c, '!' | '%' | '_') {
            pattern.push('!');
        }
        pattern.push(c);
    }
    pattern.push('%');
    pattern
}

pub fn query(home: &Path, cmd: &str, args: &[&str], compact: bool) -> Result<String> {
    let mut limit = match cmd {
        "why" => 10,
        "search" => 15,
        _ => 20,
    };
    let mut args = args.iter().copied();
    let (mut all, mut repo, mut session, mut target) = (false, None, None, None);
    while let Some(arg) = args.next() {
        match arg {
            "--all" => all = true,
            "--history" if cmd == "search" => (),
            s if s.starts_with("--repo=") && s.len() > 7 => repo = Some(&s[7..]),
            s if cmd == "checkpoints" && s.starts_with("--session=") && s.len() > 10 => {
                session = Some(&s[10..])
            }
            "--repo" => repo = Some(args.next().ok_or("repo")?),
            "--limit" if cmd != "stats" => limit = args.next().ok_or("limit")?.parse::<i64>()?,
            s if cmd != "stats" && s.starts_with("--limit=") => limit = s[8..].parse::<i64>()?,
            "--session" if cmd == "checkpoints" => session = Some(args.next().ok_or("session")?),
            s if matches!(cmd, "search" | "why")
                && !s.starts_with('-')
                && !s.is_empty()
                && target.is_none() =>
            {
                target = Some(s)
            }
            _ => return Err("history options".into()),
        }
    }
    if !(1..=500).contains(&limit)
        || all && repo.is_some()
        || matches!(cmd, "search" | "why") && target.is_none()
    {
        return Err("invalid history request".into());
    }
    let scope = if all {
        None
    } else {
        Some(
            crate::store::canonical_repo_root(Path::new(repo.unwrap_or(".")))?
                .to_str()
                .ok_or("invalid repo path")?
                .to_owned(),
        )
    };
    let (db, _) = drain(home)?;
    let format = |reply: Value| {
        if compact {
            Ok(format!("{reply}\n"))
        } else {
            display(cmd, &reply, scope.as_deref(), target)
        }
    };
    let hits=match cmd{
        "stats"=>{
            let counts=db.query_row("SELECT count(*),count(DISTINCT repo_root) FROM edit_provenance WHERE ?1 IS NULL OR repo_root=?1",[&scope],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,i64>(1)?)))?;
            let cps:i64=db.query_row("SELECT count(*) FROM turn_checkpoints WHERE ?1 IS NULL OR repo_root=?1",[&scope],|r|r.get(0))?;
            let hosts=rows(&db,"SELECT harness,count(*) AS count FROM edit_provenance WHERE ?1 IS NULL OR repo_root=?1 GROUP BY harness ORDER BY count DESC",[&scope])?;
            let _guard=lock(home,".history.flock")?;
            let spool=home.join("spool.jsonl");
            let mut pending=0;
            if spool.try_exists()?{lines(private_file(&spool,false)?,|_|{pending+=1;Ok(())})?;}
            return format(json!({"memoryHome":home,"dbPath":home.join("history/state.sqlite"),"repoFilter":scope.as_deref().unwrap_or("(all repos)"),
                "provenanceCount":counts.0,"repoCount":counts.1,"checkpointCount":cps,"harnesses":hosts,"spoolPending":pending}));
        }
        "why"=>{
            let name=target.ok_or("target")?;
            let path=name.strip_prefix("./").unwrap_or(name).replace('\\',"/");
            rows(&db,"SELECT id,harness,repo_name,file_path,tool_name,git_branch,git_head,hunk_headers,session_id,step_idx,transcript_path,prompt_excerpt,strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
                FROM edit_provenance WHERE (?1 IS NULL OR repo_root=?1) AND file_path LIKE ?2 ESCAPE '!' ORDER BY created_at DESC LIMIT ?3",
                rusqlite::params![scope,literal_pattern(&path),limit])?
        }
        "checkpoints"=>rows(&db,"SELECT id,harness,repo_name,repo_root,session_id,turn_num,git_ref,tree_sha,commit_sha,base_head,git_branch,changed_files,prompt_excerpt,strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
            FROM turn_checkpoints WHERE (?1 IS NULL OR repo_root=?1) AND (?2 IS NULL OR session_id=?2) ORDER BY created_at DESC LIMIT ?3",
            rusqlite::params![scope,session,limit])?,
        "search"=>{
            let term=literal_pattern(target.ok_or("term")?);
            let mut out=Vec::new();
            for (table,kind,key,step,detail) in [
                ("edit_provenance","provenance","file_path","step_idx","hunk_headers"),
                ("turn_checkpoints","checkpoint","git_ref","turn_num","changed_files")]{
                let sql=format!("SELECT '{kind}' AS kind,harness,repo_name,{key} AS target,session_id,{step} AS step_idx,prompt_excerpt,{detail} AS detail,transcript_path,strftime('%Y-%m-%d %H:%M:%S',created_at) AS ts
                  FROM {table} WHERE (?1 IS NULL OR repo_root=?1) AND (prompt_excerpt LIKE ?2 ESCAPE '!' OR {key} LIKE ?2 ESCAPE '!' OR {detail} LIKE ?2 ESCAPE '!') ORDER BY created_at DESC LIMIT ?3");
                out.extend(rows(&db,&sql,rusqlite::params![scope,term,limit])?);
            }
            out.sort_by(|a,b|b["ts"].as_str().cmp(&a["ts"].as_str()));
            out.truncate(limit as usize);
            out
        }
        _=>return Err("history command".into())
    };
    format(Value::Array(hits))
}

fn display(cmd: &str, reply: &Value, scope: Option<&str>, target: Option<&str>) -> Result<String> {
    use std::fmt::Write;
    let mut result = String::new();
    if cmd == "stats" {
        writeln!(
            result,
            "umbra ({})\n  DB: {}\n  Provenance rows: {} across {} repo(s)\n  Turn checkpoints: {}\n  Pending spool: {}",
            reply["repoFilter"].as_str().unwrap_or_default(),
            reply["dbPath"].as_str().unwrap_or_default(),
            reply["provenanceCount"],
            reply["repoCount"],
            reply["checkpointCount"],
            reply["spoolPending"]
        )?;
        let hosts = reply["harnesses"].as_array().ok_or("harnesses")?;
        if !hosts.is_empty() {
            let names = hosts
                .iter()
                .map(|h| {
                    format!(
                        "{}={}",
                        h["harness"].as_str().unwrap_or_default(),
                        h["count"]
                    )
                })
                .collect::<Vec<_>>();
            writeln!(result, "  Harnesses: {}", names.join(", "))?;
        }
        return Ok(result);
    }
    let rows = reply.as_array().ok_or("history rows")?;
    if rows.is_empty() {
        let term = target.unwrap_or_default();
        let title = match cmd {
            "why" => format!(
                "No provenance found for \"{}\"",
                term.strip_prefix("./").unwrap_or(term).replace('\\', "/")
            ),
            "search" => format!("No matches for \"{term}\""),
            _ => "No checkpoints recorded".into(),
        };
        let hint = scope
            .and_then(|s| Path::new(s).file_name())
            .map(|s| {
                format!(
                    " (scoped to repo \"{}\"; pass --all to query across all repos)",
                    s.to_string_lossy()
                )
            })
            .unwrap_or_default();
        writeln!(result, "{title}{hint}.")?;
    }
    for row in rows {
        let get = |key: &str| row[key].as_str().unwrap_or_default();
        let prompt = if get("prompt_excerpt").is_empty() {
            "(none)"
        } else {
            get("prompt_excerpt")
        };
        let suffix = |key: &str, sep: &str| {
            if get(key).is_empty() {
                String::new()
            } else {
                format!("{sep}{}", get(key))
            }
        };
        let ts = get("ts");
        let host = get("harness");
        let session = get("session_id");
        match cmd {
            "why" => {
                let step = row["step_idx"]
                    .as_i64()
                    .filter(|n| *n >= 0)
                    .map(|n| format!(" @ step {n}"))
                    .unwrap_or_default();
                writeln!(
                    result,
                    "{ts} | {host} | {session}{step} | {} | {}\n    prompt: \"{prompt}\"{}{}",
                    get("tool_name"),
                    get("file_path"),
                    suffix("hunk_headers", " | "),
                    suffix("transcript_path", "\n    transcript: ")
                )?;
            }
            "search" => writeln!(
                result,
                "[{}] {ts} | {host} | {session} | {}\n    prompt: \"{prompt}\"{}",
                get("kind"),
                get("target"),
                suffix("detail", " | ")
            )?,
            _ => writeln!(
                result,
                "{ts} | {} | {host} | turn-{} | {}\n    files: {}\n    prompt: \"{prompt}\"",
                get("id"),
                row["turn_num"],
                get("git_ref"),
                if get("changed_files").is_empty() {
                    "(baseline)"
                } else {
                    get("changed_files")
                }
            )?,
        }
    }
    Ok(result)
}
