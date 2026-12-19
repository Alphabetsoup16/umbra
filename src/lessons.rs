//! Lesson files are shared with Hermes. Only fixed catalogue entries can become advice.
use crate::{
    Result,
    store::{git, now, uid},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::Read,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
};

fn id(text: &str) -> String {
    format!("{:x}", Sha256::digest(text))[..16].to_owned()
}
fn load(path: &Path, time: i64, strict: bool) -> Result<Vec<Value>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    if !m.is_file() || m.len() > 131072 || m.uid() != uid() || m.mode() & 0o077 != 0 {
        return Err("lesson permissions".into());
    }
    let mut raw = vec![];
    file.take(131073).read_to_end(&mut raw)?;
    if raw.len() as u64 != m.len() {
        return Err("lesson changed".into());
    }
    let mut rows: Vec<Value> = serde_json::from_slice(&raw)?;
    if !rows.iter().all(|v| {
        v.is_object()
            && (!strict
                || v["saved"].is_i64()
                    && ["kind", "id", "source", "text"]
                        .iter()
                        .all(|k| v[*k].is_string()))
    }) {
        return Err("invalid lesson file".into());
    }
    rows.retain(|v| {
        v["saved"]
            .as_i64()
            .is_some_and(|n| n <= time && n > time - 90 * 86400)
            && v["text"].is_string()
    });
    Ok(rows)
}
fn write(path: &Path, rows: &[Value]) -> Result<()> {
    let raw = serde_json::to_vec(rows)?;
    if raw.len() > 131072 {
        return Err("lesson limit".into());
    }
    let temp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut out = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&temp)?;
    use std::io::Write;
    let result = out
        .write_all(&raw)
        .and_then(|_| out.sync_all())
        .and_then(|_| fs::rename(&temp, path));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    Ok(result?)
}
fn recall(rows: &[Value], tips: &Value) -> Result<Value> {
    let reservation = regex_lite::Regex::new(r"\breservation\b")?;
    let boundary =
        regex_lite::Regex::new(r"\b(ceil_div|discount|waiver|clamp|inclusive|refund_limit)\b")?;
    let mut items = vec![];
    for row in rows.iter().take(88) {
        let mut push = |key: &str| {
            if tips[key].is_string()
                && items.len() < 3
                && !items.iter().any(|v: &Value| v["key"] == key)
            {
                items.push(json!({"key":key,"tip":tips[key]}));
            }
        };
        let source = row["source"].as_str().unwrap_or("");
        let text = row["text"].as_str().unwrap_or("");
        match row["kind"].as_str() {
            Some("procedure") if matches!(source, "verified-law" | "validation-evidence") => {
                if reservation.is_match(text) {
                    push("concurrency");
                } else if boundary.is_match(text) {
                    push("boundary");
                }
                push("replay");
            }
            Some("outcome") if row["success"] == true => push(source),
            Some("preference") => {
                if let Some(key) = source.strip_prefix("shared-") {
                    push(key);
                }
            }
            _ => (),
        }
    }
    Ok(Value::Array(items))
}
pub fn run(home: &Path, cmd: &str, opts: &[&str]) -> Result<Value> {
    let mut query = None;
    let mut personal = false;
    let mut limit = 10;
    let mut repo = None;
    let mut args = opts.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "--personal" if cmd == "lessons" => personal = true,
            "--limit" if cmd == "lessons" => {
                limit = args.next().ok_or("limit")?.parse::<usize>()?
            }
            "--repo" => repo = Some(args.next().ok_or("repo")?),
            s if !s.starts_with('-') && query.is_none() && cmd != "recall" => query = Some(s),
            _ => return Err("lesson arguments".into()),
        }
    }
    if !(1..=64).contains(&limit) || personal && repo.is_some() {
        return Err("lesson scope".into());
    }
    let scope = if personal {
        "hermes-personal".to_owned()
    } else {
        let dir = Path::new(repo.unwrap_or("."));
        let root = git(dir, &["rev-parse", "--show-toplevel"])?;
        if repo.is_some() && std::env::current_dir()?.join(dir) != Path::new(&root) {
            return Err("exact root".into());
        }
        root
    };
    let dir = home.join("lessons");
    let path = dir.join(format!("{}.json", id(&scope)));
    let tips = &serde_json::from_str::<Value>(include_str!("../resources/tips.json"))?;
    if cmd == "learn" {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
    }
    if !dir.try_exists()? {
        return Ok(json!([]));
    }
    let m = dir.symlink_metadata()?;
    if dir.canonicalize()? != dir || !m.is_dir() || m.mode() & 0o022 != 0 || m.uid() != uid() {
        return Err("unsafe lessons".into());
    }
    if cmd == "learn" {
        let tag = query.ok_or("tip")?;
        let tip = tips[tag].as_str().ok_or("unknown tip")?;
        let slot = format!("shared-{tag}");
        let key = id(&format!("{scope}|preference|{slot}"));
        let _lock = crate::history::lock(&dir, ".lock")?;
        let time = now()? as i64;
        let mut rows = load(&path, time, true)?;
        rows.retain(|r| r["id"] != key);
        rows.insert(
            0,
            json!({"id":key,"saved":time,"kind":"preference","text":tip,"source":slot}),
        );
        if rows.iter().any(|row| row["kind"] == "outcome") {
            let (mut other, outcomes): (Vec<_>, Vec<_>) =
                rows.into_iter().partition(|r| r["kind"] != "outcome");
            other.truncate(64);
            other.extend(outcomes.into_iter().take(24));
            rows = other;
        }
        rows.truncate(88);
        write(&path, &rows)?;
        return Ok(json!({"saved":tag,"id":key}));
    }
    let rows = load(&path, now()? as i64, false)?;
    if cmd == "recall" {
        return recall(&rows, tips);
    }
    let needle = query.unwrap_or("").to_lowercase();
    Ok(Value::Array(
        rows.into_iter()
            .filter(|v| {
                v["text"]
                    .as_str()
                    .is_some_and(|s| s.to_lowercase().contains(&needle))
            })
            .take(limit)
            .collect(),
    ))
}
