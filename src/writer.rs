//! Fenced checkout ownership shared by the CLI and edit hooks.
use crate::{Result, store::*};
use rusqlite::{OptionalExtension, Transaction, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};

#[derive(Default)]
struct Args<'a> {
    host: &'a str,
    session: &'a str,
    generation: Option<i64>,
    expect: Option<&'a str>,
    paths: Vec<&'a str>,
}
impl<'a> Args<'a> {
    fn parse(cmd: &str, args: &[&'a str]) -> Result<Self> {
        let mut a = Self {
            host: "human",
            ..Default::default()
        };
        let mut rest = args.iter().copied();
        while let Some(arg) = rest.next() {
            match arg {
                "--host" => a.host = rest.next().ok_or("host")?,
                "--session" => a.session = rest.next().ok_or("session")?,
                "--generation" if cmd != "claim" => {
                    a.generation = Some(rest.next().ok_or("generation")?.parse()?)
                }
                "--expect" if cmd == "guard" => a.expect = Some(rest.next().ok_or("expect")?),
                p if cmd == "claim" && !p.starts_with('-') => a.paths.push(p),
                _ => return Err("unsupported arguments".into()),
            }
        }
        if !matches!(
            a.host,
            "codex" | "antigravity" | "claude" | "human" | "hermes"
        ) || cmd != "recover" && (a.session.is_empty() || a.session.starts_with('-'))
            || cmd == "claim" && a.paths.is_empty()
            || cmd != "claim" && a.generation.is_none()
            || a.expect.is_some_and(|t| t.is_empty() || t.starts_with('-'))
        {
            return Err("writer arguments".into());
        }
        Ok(a)
    }
}

pub(crate) fn key(root: &Path, cwd: &Path, name: &str) -> Result<String> {
    if name.is_empty()
        || name
            .split('/')
            .any(|p| matches!(p, "." | "..") || p.eq_ignore_ascii_case(".git"))
    {
        return Err("unsafe path".into());
    }
    let path = cwd.join(name);
    let parent = path
        .ancestors()
        .skip(1)
        .find(|p| p.exists())
        .ok_or("parent")?;
    if parent.canonicalize()? != parent {
        return Err("symlink".into());
    }
    match path.symlink_metadata() {
        Ok(m) if m.is_file() => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        _ => return Err("file type".into()),
    }
    // Git emits one separator between components, even for a claim like a//b.
    let rel: std::path::PathBuf = path.strip_prefix(root)?.components().collect();
    digest(&[&claim_name(rel.to_str().ok_or("path")?)])
}
// Match the existing Python key order. Never rewrite a filesystem operand.
pub(crate) fn claim_name(rel: &str) -> String {
    use caseless::Caseless;
    use unicode_normalization::UnicodeNormalization;
    if rel.is_ascii() {
        rel.to_ascii_lowercase()
    } else {
        rel.nfc().default_case_fold().collect()
    }
}
#[test]
fn normalized_claims() {
    assert_eq!(
        claim_name("Café/STRAẞE.rs"),
        claim_name("Cafe\u{301}/strasse.rs")
    );
    assert_eq!(claim_name("Σ/ς"), "σ/σ");
    assert_ne!(claim_name("café"), claim_name("cafe"));
    assert_ne!(claim_name("Ａ"), claim_name("a"));
}
fn guard(db: &rusqlite::Connection, s: &Scope, owner: &str, a: &Args) -> Result<Value> {
    let generation = a.generation.ok_or("generation")?;
    #[derive(PartialEq)]
    struct ActiveClaim(BTreeSet<String>);
    let current_claim = || -> Result<ActiveClaim> {
        let (raw, seen) = db.query_row(
            "SELECT l.paths,l.seen FROM leases l JOIN config c ON c.project=l.project
             WHERE l.project=? AND l.tree=? AND l.owner=? AND l.gen=?
             AND l.branch=? AND l.base=? AND c.mode='managed'",
            params![s.project, s.tree, owner, generation, s.branch, s.head],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?)),
        )?;
        if s.branch.is_empty() || !(0.0..900.).contains(&(now()? - seen)) {
            return Err("invalid lease".into());
        }
        Ok(ActiveClaim(serde_json::from_str(&raw)?))
    };
    let claimed = current_claim()?;
    let tree = git(&s.root, &["write-tree"])?;
    let changes = git(
        &s.root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
            &s.head,
            &tree,
            "--",
        ],
    )?;
    if changes.is_empty()
        || !git(&s.root, &["diff", "--no-ext-diff", "--name-only"])?.is_empty()
        || !git(&s.root, &["ls-files", "--others", "--exclude-standard"])?.is_empty()
    {
        return Err("stage only reviewed paths".into());
    }
    for path in changes.split_terminator('\0') {
        if !claimed.0.contains(&key(&s.root, &s.root, path)?) {
            return Err("unclaimed change".into());
        }
    }
    let fields = packed(&[&s.branch, &s.head, &tree])?;
    let token = format!(
        "{:x}",
        Sha256::digest(format!("[{generation}, {}", &fields[1..]))
    );
    if a.expect.is_some_and(|expected| expected != token)
        || Scope::at(&s.root)? != *s
        || git(&s.root, &["write-tree"])? != tree
        || current_claim()? != claimed
    {
        return Err("ownership or reviewed content changed".into());
    }
    Ok(json!({"review":token,"matched":a.expect.is_some()}))
}

pub fn run(home: &Path, cmd: &str, opts: &[&str]) -> Result<Value> {
    let args = Args::parse(cmd, opts)?;
    let owner = digest(&[args.host, args.session])?;
    let cwd = std::env::current_dir()?;
    let s = Scope::at(&cwd)?;
    let mut db = open(home, "live", uid())?;
    if cmd == "guard" {
        return guard(&db, &s, &owner, &args);
    }
    let mut keys = BTreeSet::new();
    for path in args.paths {
        let Ok(k) = key(&s.root, &cwd, path) else {
            return Ok(
                json!({"blocked":"Cannot safely claim these paths. Verify the checkout and file types."}),
            );
        };
        keys.insert(k);
    }
    let clean = git(&s.root, &["status", "--porcelain", "--untracked-files=all"])?.is_empty();
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let at = now()?;
    let (blocked, overlap) = match cmd {
        "claim" => reserve(&tx, &s, args.host, &owner, &keys, clean)?,
        "release" if clean => {
            if tx.execute(
                "DELETE FROM leases WHERE project=? AND tree=? AND owner=? AND gen=?",
                params![s.project, s.tree, owner, args.generation],
            )? != 1
            {
                return Err("wrong lease".into());
            }
            tx.execute(
                "INSERT OR REPLACE INTO sessions VALUES(?,?,?,?,?,?,'completed',?)",
                params![s.project, s.tree, owner, args.host, s.branch, s.head, at],
            )?;
            (None, 0)
        }
        "recover" if clean => {
            let who: String = tx.query_row(
                "SELECT owner FROM leases WHERE project=? AND tree=? AND gen=? AND seen<=?",
                params![s.project, s.tree, args.generation, at - 900.],
                |r| r.get(0),
            )?;
            tx.execute(
                "DELETE FROM leases WHERE tree=? AND gen=?",
                params![s.tree, args.generation],
            )?;
            tx.execute("UPDATE sessions SET state='completed',seen=? WHERE project=? AND tree=? AND owner=?",params![at,s.project,s.tree,who])?;
            (None, 0)
        }
        _ => return Err("dirty checkout".into()),
    };
    // Prepare the whole receipt before commit so reporting errors cannot leave an invisible write.
    let mut reply = crate::status::report(home, &tx, &s, cmd, args.host, &owner, None)?;
    reply["blocked"] = json!(blocked);
    reply["overlap"] = json!(overlap);
    tx.commit()?;
    Ok(reply)
}
pub fn reserve(
    tx: &Transaction,
    s: &Scope,
    host: &str,
    owner: &str,
    keys: &BTreeSet<String>,
    clean: bool,
) -> Result<(Option<&'static str>, i64)> {
    if mode(tx, &s.project)? != "managed" {
        return Err("mode".into());
    }
    let at = now()?;
    let lease = tx
        .query_row(
            "SELECT owner,branch,base,seen,paths FROM leases WHERE tree=?",
            [&s.tree],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, f64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        )
        .optional()?;
    let reason = match lease {
        Some((who, ..)) if who != owner => {
            Some("Checkout already claimed. Pause or use umbra isolate in a separate branch.")
        }
        Some((_, branch, base, seen, _))
            if branch != s.branch || base != s.head || !(0.0..900.).contains(&(at - seen)) =>
        {
            Some("Lease expired or HEAD moved. Reconcile and release before continuing.")
        }
        None if !clean => Some("Checkout already dirty. Preserve changes and isolate."),
        Some((_, _, _, _, paths)) => {
            let mut set: BTreeSet<String> = serde_json::from_str(&paths)?;
            set.extend(keys.iter().cloned());
            tx.execute(
                "UPDATE leases SET paths=?,seen=? WHERE tree=?",
                params![serde_json::to_string(&set)?, at, s.tree],
            )?;
            None
        }
        None => {
            tx.execute("INSERT INTO leases(project,tree,owner,branch,base,paths,seen) VALUES(?,?,?,?,?,?,?)",params![s.project,s.tree,owner,s.branch,s.head,serde_json::to_string(&keys)?,at])?;
            None
        }
    };
    let overlap: i64 = tx.query_row(
        "SELECT count(*) FROM leases WHERE project=? AND tree<>? AND EXISTS(SELECT 1 FROM json_each(leases.paths) p JOIN json_each(?) k ON p.value=k.value)",
        params![s.project, s.tree, serde_json::to_string(&keys)?],
        |r| r.get(0),
    )?;
    tx.execute(
        "INSERT OR REPLACE INTO sessions VALUES(?,?,?,?,?,?,?,?)",
        params![
            s.project,
            s.tree,
            owner,
            host,
            s.branch,
            s.head,
            if reason.is_some() {
                "blocked"
            } else {
                "active"
            },
            at
        ],
    )?;
    Ok((reason, overlap))
}
