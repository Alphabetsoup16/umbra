pub const GUIDE: &str = "Umbra reuse check. Trace callers and tests, reuse existing helpers or built-ins, make the smallest complete change. Reproduce risky edges before and after. Review scope and dependencies, report gaps.";
use crate::{Result, store::*};
use serde_json::{Value, json};
use std::{collections::BTreeSet, path::Path};

pub fn review(symbol: Option<&str>) -> Result<Value> {
    let s = Scope::at(Path::new("."))?;
    let paths = git(&s.root, &["ls-files", "-z"])?;
    let mut manifests = Vec::new();
    for p in paths.split_terminator('\0') {
        let Some(name) = p.rsplit('/').next() else {
            continue;
        };
        if !matches!(
            name,
            "package.json"
                | "go.mod"
                | "Cargo.toml"
                | "pyproject.toml"
                | "requirements.txt"
                | "Gemfile"
        ) {
            continue;
        }
        if !excluded(p) {
            manifests.push(p);
        }
        if manifests.len() == 10 {
            break;
        }
    }
    let changed = git(
        &s.root,
        &[
            "diff",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
            "HEAD",
        ],
    )?;
    let new = git(
        &s.root,
        &["ls-files", "--others", "--exclude-standard", "-z"],
    )?;
    let files: BTreeSet<_> = changed
        .split_terminator('\0')
        .chain(new.split_terminator('\0'))
        .collect();
    if files.iter().any(|p| p.contains('\n')) {
        return Err("unusual path".into());
    }
    let tests = files
        .iter()
        .filter(|p| {
            p.split(['/', '_', '.', '-']).any(|part| {
                matches!(
                    part.to_ascii_lowercase().as_str(),
                    "test" | "tests" | "spec"
                )
            })
        })
        .count();
    let deps = files.iter().any(|p| {
        p.ends_with(".lock")
            || p.ends_with("go.mod")
            || p.ends_with("go.sum")
            || p.ends_with("json") && p.contains("package")
            || p.ends_with("txt") && p.contains("requirements")
            || p.strip_suffix("toml").is_some_and(|x| {
                x.get(..x.len().saturating_sub(1))
                    .is_some_and(|s| s.ends_with("pyproject"))
            })
    });
    let mut result = json!({"guidance":GUIDE,
        "manifests":manifests,"changed":files.len(),"dependency_changes":deps,"test_files_touched":tests,
        "test_evidence":"unknown","review":["Check untouched callers and fixtures","Remove speculative layers and unrelated edits"]});
    if let Some(name) = symbol {
        if name.len() > 80 {
            return Err("long identifier".into());
        }
        let mut hits = crate::navigation::scan(&[name], false)?;
        for item in hits["matches"].as_array_mut().ok_or("matches")? {
            item["untouched"] = json!(!files.contains(item["path"].as_str().ok_or("path")?));
        }
        result["candidates"] = hits;
    }
    Ok(result)
}

pub fn help(words: &[&str]) -> Option<String> {
    if !matches!(
        words,
        [] | ["--help" | "-h" | "help" | "-v" | "--version", ..] | [_, "-h" | "--help"]
    ) {
        return None;
    }
    let catalogue: Value = serde_json::from_str(include_str!("../resources/help.json")).ok()?;
    let version = env!("CARGO_PKG_VERSION");
    let commands = &catalogue["commands"];
    let topic = match words {
        [] | ["--help" | "-h", ..] | ["help"] => {
            let lines = catalogue["top"]
                .as_array()?
                .iter()
                .map(|line| {
                    if let Some(text) = line.as_str() {
                        Some(text.replace("{version}", version))
                    } else {
                        let name = line["command"].as_str()?;
                        Some(format!(
                            "  {name:<16}{}",
                            commands[name]["summary"].as_str()?
                        ))
                    }
                })
                .collect::<Option<Vec<_>>>()?;
            return Some(lines.join("\n"));
        }
        ["-v" | "--version", ..] => return Some(format!("umbra {version}")),
        ["help", topic, ..] | [topic, "--help" | "-h"] => *topic,
        _ => return None,
    };
    let spec = &commands[topic];
    let mut text = format!(
        "umbra {topic} — {}\n\nUsage:\n  {}",
        spec["summary"].as_str()?,
        spec["usage"].as_str()?
    );
    if let Some(details) = spec["details"].as_array().filter(|d| !d.is_empty()) {
        text.push('\n');
        for line in details {
            text.push('\n');
            text.push_str(line.as_str()?);
        }
    }
    Some(text)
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

pub fn map(opts: &[&str]) -> Result<Value> {
    let mut scope = String::new();
    let mut limit = 16;
    let (flags, rest) = opts.as_chunks::<2>();
    for pair in flags {
        match pair[0] {
            "--limit" => limit = pair[1].parse::<usize>()?,
            "--path" => scope = pair[1].to_ascii_lowercase(),
            _ => return Err("unknown option".into()),
        }
    }
    if !rest.is_empty()
        || !(1..=25).contains(&limit)
        || scope.len() > 160
        || !simple(&scope)
        || scope.starts_with('/')
        || scope.split('/').any(|p| p.starts_with('.'))
    {
        return Err("map arguments".into());
    }
    let root = git(Path::new("."), &["rev-parse", "--show-toplevel"])?;
    let (tracked, names) = crate::navigation::index(Path::new(&root), &scope, true)?;
    let paths = names.iter().map(String::as_str).collect::<Vec<_>>();
    let mut groups = groups(&paths, false);
    let top = counts(&groups, 12);
    let dirs = self::groups(&paths, true);
    let mut sample = vec![];
    while sample.len() < limit.min(paths.len()) {
        for (_, bucket) in &mut groups {
            if let Some(p) = bucket.pop_front() {
                sample.push(p);
            }
            if sample.len() == limit {
                break;
            }
        }
    }
    sample.sort_unstable();

    Ok(
        json!({"tracked_entries":tracked,"eligible":paths.len(),"paths":sample,"truncated":paths.len()>limit,
        "top_level":top,"busiest_dirs":counts(&dirs,10),
        "scope":"Tracked index paths only. Narrow by path substring. Verify current contents with repo_evidence."}),
    )
}
type Groups<'a> = Vec<(&'a str, std::collections::VecDeque<&'a str>)>;
fn groups<'a>(paths: &[&'a str], deep: bool) -> Groups<'a> {
    let mut groups: Groups<'a> = Vec::new();
    let mut indices = std::collections::HashMap::new();
    for &p in paths {
        let key = if deep {
            p.rsplit_once('/')
        } else {
            p.split_once('/')
        }
        .map_or("(root)", |x| x.0);
        let i = *indices.entry(key).or_insert_with(|| {
            groups.push((key, Default::default()));
            groups.len() - 1
        });
        groups[i].1.push_back(p);
    }
    groups.sort_by_key(|(_, v)| std::cmp::Reverse(v.len()));
    groups
}
fn counts<'a>(groups: &Groups<'a>, limit: usize) -> Vec<(&'a str, usize)> {
    groups
        .iter()
        .take(limit)
        .map(|(k, v)| (*k, v.len()))
        .collect()
}

pub fn evidence(home: &Path, opts: &[&str]) -> Result<Value> {
    use rusqlite::{Connection, OpenFlags, params};
    use std::os::unix::fs::MetadataExt;
    let mut term = None;
    let mut limit = 6usize;
    let mut args = opts.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "--evidence" => (),
            "--" if term.is_none() && args.len() == 1 => {
                term = args.next().filter(|v| !v.is_empty());
                break;
            }
            "--limit" => limit = args.next().ok_or("missing limit")?.parse()?,
            s if s.starts_with("--limit=") => limit = s[8..].parse()?,
            s if term.is_none() && !s.starts_with('-') && s.len() <= 240 => term = Some(s),
            _ => return Err("Use a profile or job number for evidence".into()),
        }
    }
    if !(1..=20).contains(&limit) {
        return Err("invalid limit".into());
    }
    let s = Scope::at(Path::new("."))?;
    let folder = home.join("live");
    let path = folder.join("state.sqlite");
    let mut hits = Vec::new();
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
        let db = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )?;
        db.busy_timeout(std::time::Duration::from_millis(650))?;
        db.execute_batch("PRAGMA trusted_schema=OFF;PRAGMA query_only=ON;")?;
        if db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))? > 2 {
            return Err("unknown database version".into());
        }
        if db.table_exists(None, "failures")? {
            let mut stmt=db.prepare("SELECT id,profile,host,state,tests,skipped,locations FROM jobs JOIN failures ON job=id WHERE project=?1 AND tree=?2 AND branch=?3 AND base=?4 AND state='failed' AND seen BETWEEN ?5 AND ?6 AND (?7='' OR profile=?7 OR CAST(id AS TEXT)=?7) ORDER BY id DESC LIMIT ?8")?;
            let at = now()?;
            let mut rows = stmt.query(params![
                s.project,
                s.tree,
                s.branch,
                s.head,
                at - 86400.,
                at,
                term.unwrap_or_default(),
                limit as i64 + 1
            ])?;
            while let Some(r) = rows.next()? {
                let locations: Value = serde_json::from_str(r.get_ref(6)?.as_str()?)?;
                hits.push(json!({"id":r.get::<_,i64>(0)?,"profile":r.get::<_,String>(1)?,"host":r.get::<_,String>(2)?,"state":"failed","tests":r.get::<_,Option<i64>>(4)?,"skipped":r.get::<_,Option<i64>>(5)?,"locations":locations}));
            }
        }
    }
    let truncated = hits.len() > limit;
    hits.truncate(limit);
    Ok(
        json!({"matches":hits,"truncated":truncated,"scope":"Historical failed checks here on this branch and HEAD within 24h. Up to five verified locations per run. Recheck working changes."}),
    )
}
pub fn isolate(user: &Path, home: &Path, opts: &[&str]) -> Result<Value> {
    let (host, head) = match opts {
        ["--host", host, head] | [head, "--host", host] => (*host, *head),
        [head] => ("human", *head),
        _ => return Err("Expected host and full base SHA".into()),
    };
    let s = Scope::at(Path::new("."))?;
    if !matches!(
        host,
        "codex" | "hermes" | "claude" | "antigravity" | "human"
    ) || mode(&open(home, "live", uid())?, &s.project)? != "managed"
        || head != s.head
        || !matches!(head.len(), 40 | 64)
        || !head.bytes().all(|c| c.is_ascii_hexdigit())
    {
        return Err("provide current full base SHA in managed mode".into());
    }
    let label = format!("umbra-{}", &crate::recovery::uuid()?.replace('-', "")[..12]);
    let parent = if host == "codex" {
        user.join(".codex/worktrees")
    } else {
        s.root.parent().ok_or("parent")?.to_owned()
    };
    let target = parent
        .join(&label)
        .join(s.root.file_name().ok_or("repo name")?);
    if target.try_exists()? {
        return Err("target exists".into());
    }
    git(
        &s.root,
        &[
            "worktree",
            "add",
            "-b",
            &format!("umbra/{label}"),
            target.to_str().ok_or("target")?,
            head,
        ],
    )?;
    let other = Scope::at(&target)?;
    if other.root != target.canonicalize()?
        || other.project != s.project
        || other.tree == s.tree
        || other.head != head
    {
        return Err("unexpected worktree".into());
    }
    Ok(
        json!({"switch_to":target,"base":head,"next":"Change directories and claim there before editing."}),
    )
}

/// Help metadata is also the source of allowed history flags and usage strings.
pub fn usage_error(words: &[&str]) -> Option<String> {
    let (cmd, args) = words.split_first()?;
    let catalogue: Value = serde_json::from_str(include_str!("../resources/help.json")).ok()?;
    let spec = &catalogue["commands"][cmd];
    if spec.is_null() && !matches!(*cmd, "__check" | "event") {
        let nearest = catalogue["commands"]
            .as_object()?
            .keys()
            .find(|n| n.starts_with(cmd));
        let hint = nearest
            .map(|n| format!("Did you mean {n:?}?"))
            .unwrap_or_default();
        return Some(format!(
            "Unknown command {cmd:?}.\nHint: {hint} Run \"umbra --help\" for usage."
        ));
    }
    if matches!(*cmd, "why" | "stats" | "checkpoints") {
        let flags = spec["boolFlags"]
            .as_array()?
            .iter()
            .chain(spec["valueFlags"].as_array()?)
            .filter_map(Value::as_str)
            .collect::<Vec<_>>();
        for (i, arg) in args.iter().enumerate() {
            if let Some(flag) = arg.strip_prefix("--") {
                let (name, val) = flag.split_once('=').unwrap_or((flag, ""));
                if !flags.contains(&name) {
                    return Some(format!(
                        "Unknown flag {arg:?} for command {cmd:?}.\nAllowed flags: {}",
                        flags.join(", ")
                    ));
                }
                if name == "limit" {
                    let n = if val.is_empty() {
                        args.get(i + 1).copied().unwrap_or("")
                    } else {
                        val
                    };
                    if n.parse::<usize>().is_err() {
                        return Some(format!("Invalid integer for --limit: {n:?}"));
                    }
                }
            }
        }
        if *cmd == "why" && args.is_empty() {
            return Some(format!(
                "Missing required <file> argument.\nUsage: {}",
                spec["usage"].as_str()?
            ));
        }
    }
    None
}

/// Explicit opt-in adapters to the installed Hermes plugins. Never import from a checkout.
pub fn plugin(home: &Path, cmd: &str, opts: &[&str]) -> Result<i32> {
    use std::{
        process::{Command, Stdio},
        time::Duration,
    };
    let tools = "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin";
    let py = tools
        .split(':')
        .map(|d| Path::new(d).join("python3"))
        .find(|p| p.is_file())
        .ok_or("Hermes requires Python")?;
    let mut child = Command::new(py);
    child
        .env_clear()
        .env("PATH", tools)
        .env("LANG", "en_US.UTF-8")
        .env("UMBRA_HOME", home)
        .args(["-ISB", "-c", include_str!("../resources/shared.py"), cmd]);
    if cmd != "papers" {
        child.current_dir(git(Path::new("."), &["rev-parse", "--show-toplevel"])?);
    }
    let mut args = vec![];
    match (cmd, opts) {
        ("verify", ["--stdin"]) => args.push("--stdin"),
        ("structure", _) => {
            let mut path = None;
            let mut it = opts.iter().copied();
            while let Some(a) = it.next() {
                if a == "--path" {
                    path = Some(it.next().ok_or("path")?)
                } else {
                    args.push(a)
                }
            }
            if args.len() != 2 {
                return Err("use umbra structure <language> <pattern>".into());
            }
            args.extend(path);
        }
        ("papers", _) => args.extend_from_slice(opts),
        _ => return Err("Use umbra verify --stdin < request.json".into()),
    }
    child.args(args);
    let input = if cmd == "verify" {
        Stdio::inherit()
    } else {
        Stdio::null()
    };
    let out = crate::execute_input(
        child,
        Duration::from_secs(if cmd == "verify" { 210 } else { 180 }),
        crate::LIMIT,
        input,
    )?;
    use std::io::Write;
    std::io::stdout().write_all(&out.stdout)?;
    std::io::stderr().write_all(&out.stderr)?;
    Ok(out.code)
}
