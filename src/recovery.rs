//! Recovery never uses the user's index or retries mutations via another runtime.
use crate::{
    Result, history,
    store::{canonical_repo_root, git, git_command},
};
use rusqlite::{Connection, params};
use std::{
    fs,
    io::Read,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    time::Duration,
};
pub fn uuid() -> Result<String> {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    bytes[6] = bytes[6] & 15 | 64;
    bytes[8] = bytes[8] & 63 | 128;
    let h = format!("{:032x}", u128::from_be_bytes(bytes));
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &h[..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..]
    ))
}
struct Index(PathBuf);
impl Drop for Index {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
impl Index {
    fn create() -> Result<Self> {
        let dir = std::env::temp_dir()
            .canonicalize()?
            .join(format!("umbra-{}", uuid()?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        Ok(Self(dir))
    }
    fn run(&self, root: &Path, args: &[&str]) -> Result<String> {
        let mut cmd = git_command(root);
        cmd.env("GIT_INDEX_FILE", self.0.join("index")).args(args);
        let out = crate::execute(cmd, Duration::from_secs(30))?;
        if out.code != 0 {
            return Err("Temporary Git index operation failed".into());
        }
        Ok(String::from_utf8(out.stdout)?.trim_end().to_owned())
    }
}
pub fn working(root: &Path) -> Result<String> {
    let index = Index::create()?;
    index.run(root, &["read-tree", "HEAD"])?;
    index.run(root, &["add", "-A"])?;
    index.run(root, &["write-tree"])
}
pub fn snapshot(root: &Path, tree: &str, parent: &str, safety: bool) -> Result<(String, String)> {
    let (kind, message) = if safety {
        ("safety", "Umbra safety snapshot")
    } else {
        ("checkpoint", "Umbra checkpoint")
    };
    let name = format!("refs/umbra/{kind}/{}", uuid()?);
    let mut cmd = git_command(root);
    for role in ["AUTHOR", "COMMITTER"] {
        // Honor explicit reproducible commit timestamps without inheriting Git configuration.
        let date = format!("GIT_{role}_DATE");
        if let Ok(v) = std::env::var(&date)
            && v.len() <= 64
            && v.bytes()
                .all(|b| b.is_ascii_digit() || b"-:TZ+ @".contains(&b))
        {
            cmd.env(date, v);
        }
        cmd.env(format!("GIT_{role}_NAME"), "Umbra")
            .env(format!("GIT_{role}_EMAIL"), "snapshot@umbra.invalid");
    }
    cmd.args(["commit-tree", tree, "-p", parent, "-m", message]);
    let out = crate::execute(cmd, Duration::from_secs(6))?;
    if out.code != 0 {
        return Err("Snapshot failed".into());
    }
    let sha = String::from_utf8(out.stdout)?.trim().to_owned();
    git(root, &["update-ref", "--no-deref", &name, &sha, ""])?;
    Ok((name, sha))
}
fn root(path: &Path) -> Result<PathBuf> {
    let top = git(path, &["rev-parse", "--show-toplevel"])?;
    Ok(PathBuf::from(top).canonicalize()?)
}
// Only an absent leaf under a reachable parent is a cleanup candidate.
fn missing_checkout(path: &Path) -> bool {
    path.is_absolute()
        && path.parent().is_some_and(Path::is_dir)
        && fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}
fn oid(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit())
}
struct Point {
    repo: PathBuf,
    name: String,
    tree: String,
    sha: String,
}
fn resolve(
    db: &Connection,
    scope: Option<&Path>,
    checkout: Option<&Path>,
    key: &str,
) -> Result<Point> {
    let mut stmt=db.prepare("SELECT repo_root,git_ref,tree_sha,commit_sha FROM turn_checkpoints WHERE (id=?1 OR git_ref=?1) AND (?2 IS NULL OR repo_root=?2 OR repo_root=?3) ORDER BY created_at DESC LIMIT 2")?;
    let mut rows = stmt.query(params![
        key,
        scope
            .map(|p| p.to_str().ok_or("Invalid path"))
            .transpose()?,
        checkout.and_then(Path::to_str)
    ])?;
    let point = if let Some(row) = rows.next()? {
        let p = Point {
            repo: PathBuf::from(row.get::<_, String>(0)?),
            name: row.get(1)?,
            tree: row.get(2)?,
            sha: row.get(3)?,
        };
        if rows.next()?.is_some() {
            return Err(
                "Ambiguous checkpoint. Run in its checkout or specify --repo <path>.".into(),
            );
        }
        p
    } else {
        let missing = || {
            format!(
                "Checkpoint {key:?} not found.\nHint: Run umbra checkpoints --all to list valid IDs."
            )
        };
        let repo = checkout.or(scope).ok_or_else(missing)?;
        let sha = git(
            repo,
            &[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{key}^{{commit}}"),
            ],
        )
        .map_err(|_| missing())?;
        Point {
            repo: repo.to_owned(),
            name: key.into(),
            tree: git(repo, &["rev-parse", &format!("{sha}^{{tree}}")])?,
            sha,
        }
    };
    let valid_repo = root(&point.repo).is_ok_and(|r| r == point.repo);
    if !oid(&point.sha)
        || !oid(&point.tree)
        || !valid_repo
        || git(
            &point.repo,
            &["rev-parse", "--verify", &format!("{}^{{tree}}", point.sha)],
        )? != point.tree
    {
        return Err("Checkpoint object or checkout does not match its record".into());
    }
    Ok(point)
}
fn prune_missing(db: &mut Connection, apply: bool) -> Result<()> {
    let tx = db.transaction_with_behavior(if apply {
        rusqlite::TransactionBehavior::Immediate
    } else {
        rusqlite::TransactionBehavior::Deferred
    })?;
    let mut count = 0;
    let mut edits = 0;
    let mut points = 0;
    {
        let mut stmt = tx.prepare(
            "SELECT repo_root, sum(edits), sum(points) FROM (
          SELECT repo_root, count(*) AS edits, 0 AS points FROM edit_provenance GROUP BY repo_root
          UNION ALL
          SELECT repo_root, 0, count(*) FROM turn_checkpoints GROUP BY repo_root
        ) GROUP BY repo_root ORDER BY repo_root",
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if !missing_checkout(Path::new(&path)) {
                continue;
            }
            count += 1;
            edits += row.get::<_, i64>(1)?;
            points += row.get::<_, i64>(2)?;
            if apply {
                tx.execute("DELETE FROM edit_provenance WHERE repo_root=?1", [&path])?;
                tx.execute("DELETE FROM turn_checkpoints WHERE repo_root=?1", [&path])?;
            } else {
                println!("Missing {path:?}");
            }
        }
    }
    tx.commit()?;
    let action = if apply {
        "Pruned"
    } else {
        "Preview (--apply to delete) found"
    };
    println!(
        "{action} {count} missing repo(s): {edits} provenance row(s) and {points} checkpoint(s)."
    );
    Ok(())
}
fn prune(db: &mut Connection, scope: Option<&Path>, days: u32) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut retained = false;
    let mut count = 0;
    {
        let mut stmt=tx.prepare("SELECT id,repo_root,git_ref,commit_sha FROM turn_checkpoints WHERE julianday(created_at)<julianday('now')-?1 AND (?2 IS NULL OR repo_root=?2)")?;
        let mut rows = stmt.query(params![
            days,
            scope
                .map(|p| p.to_str().ok_or("Invalid path"))
                .transpose()?
        ])?;
        let mut removed = Vec::new();
        while let Some(row) = rows.next()? {
            let repo = PathBuf::from(row.get::<_, String>(1)?);
            let name: String = row.get(2)?;
            let sha: String = row.get(3)?;
            if name.starts_with("refs/umbra/")
                && oid(&sha)
                && root(&repo).is_ok_and(|p| p == repo)
                && git(&repo, &["update-ref", "--no-deref", "-d", &name, &sha]).is_ok()
            {
                removed.push(row.get::<_, String>(0)?);
            } else {
                retained = true;
            }
        }
        let mut delete = tx.prepare("DELETE FROM turn_checkpoints WHERE id=?")?;
        for id in removed {
            count += delete.execute([id])?;
        }
    }
    tx.commit()?;
    println!("Pruned {count} checkpoint(s) older than {days} day(s).");
    if retained {
        return Err(
            "Some refs changed or were unavailable. Their records have been retained.".into(),
        );
    }
    Ok(())
}
fn check_target(repo: &Path, tree: &str) -> Result<Index> {
    let index = Index::create()?;
    index.run(repo, &["read-tree", tree])?;
    // working() starts at HEAD and skips ignored untracked files. Check
    // target ignore rules in an empty worktree before mutating the real one.
    let added = git(
        repo,
        &[
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            "--diff-filter=A",
            "HEAD",
            tree,
            "--",
        ],
    )?;
    if !added.is_empty() {
        // With skip-worktree Git reads each missing .gitignore from the
        // target index. No checkout, filters or real index writes required.
        let rules = index.run(repo, &["ls-files", "-z", "--", ":(glob)**/.gitignore"])?;
        for chunk in rules.split_terminator('\0').collect::<Vec<_>>().chunks(64) {
            let mut args = vec!["update-index", "--skip-worktree", "--"];
            args.extend_from_slice(chunk);
            index.run(repo, &args)?;
        }
        let empty = index.0.join("empty");
        fs::create_dir(&empty)?;
        let mut cmd = git_command(repo);
        cmd.env("GIT_INDEX_FILE", index.0.join("index"))
            .env("GIT_WORK_TREE", &empty)
            .args([
                "ls-files",
                "--cached",
                "--ignored",
                "--exclude-standard",
                "-z",
            ]);
        let result = crate::execute(cmd, Duration::from_secs(30))?;
        if result.code != 0 {
            return Err("Cannot check target ignore rules".into());
        }
        if !result.stdout.is_empty() {
            let ignored = String::from_utf8(result.stdout)?;

            let names: std::collections::BTreeSet<_> = added.split_terminator('\0').collect();
            if ignored.split_terminator('\0').any(|p| names.contains(p)) {
                return Err("Rewind would create an ignored file absent from HEAD".into());
            }
        }
    }
    Ok(index)
}
fn restore(cp: &Point, current: &str, target: Index) -> Result<()> {
    let repo = &cp.repo;
    let additions = git(
        repo,
        &[
            "diff",
            "--no-ext-diff",
            "--no-renames",
            "--name-only",
            "-z",
            "--diff-filter=A",
            &cp.tree,
            current,
            "--",
        ],
    )?;
    let index = Index::create()?;
    // Match the safety tree, even when the real index force-tracks an ignored file.
    index.run(repo, &["read-tree", current])?;
    let ignored = index.run(
        repo,
        &[
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "-z",
        ],
    )?;
    if !ignored.is_empty() {
        let target = git(repo, &["ls-tree", "-rz", "--name-only", &cp.tree])?;
        let paths: std::collections::BTreeSet<_> = target
            .split_terminator('\0')
            .map(crate::writer::claim_name)
            .collect();
        for path in ignored.split_terminator('\0') {
            let key = crate::writer::claim_name(path);
            let prefix = format!("{key}/");
            if Path::new(&key)
                .ancestors()
                .any(|p| paths.contains(p.to_str().unwrap_or_default()))
                || paths
                    .range(prefix.clone()..)
                    .next()
                    .is_some_and(|p| p.starts_with(&prefix))
            {
                return Err("Rewind would overwrite an ignored path".into());
            }
        }
    }

    let head = git(repo, &["rev-parse", "--verify", "HEAD"])?;
    let (name, sha) = snapshot(repo, current, &head, true)?;
    println!("Safety snapshot saved at {name} ({}).", &sha[..8]);
    if working(repo)? != current {
        return Err("Checkout changed during recovery".into());
    }
    for rel in additions.split_terminator('\0') {
        let file = repo.join(rel);
        let mut parent = file.parent().ok_or("Invalid path")?;
        if !file.starts_with(repo)
            || parent.canonicalize()? != parent
            || Path::new(rel)
                .components()
                .any(|p| !matches!(p, std::path::Component::Normal(_)))
        {
            return Err("Unexpected recovery path".into());
        }
        fs::remove_file(&file)?;
        while parent != repo {
            match fs::remove_dir(parent) {
                Ok(()) => parent = parent.parent().ok_or("Invalid path")?,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::AlreadyExists
                    ) =>
                {
                    break;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    target.run(
        repo,
        &["checkout-index", "--ignore-skip-worktree-bits", "-a", "-f"],
    )?;
    if working(repo)? != cp.tree {
        return Err(
            format!("Rewind did not reproduce the checkpoint. Safety snapshot: {name}").into(),
        );
    }
    println!("Restored working tree to {} ({}).", cp.name, &cp.tree[..8]);
    Ok(())
}
pub fn run(home: &Path, command: &str, args: &[&str]) -> Result<()> {
    let mut args = args.iter().copied();
    let mut repo = None;
    let mut days = 30u32;
    let mut days_set = false;
    let mut all = false;
    let mut missing_repos = false;
    let mut apply = false;
    let mut pos = Vec::new();
    while let Some(arg) = args.next() {
        match arg {
            "--apply" if matches!(command, "rewind" | "prune") => apply = true,
            "--all" if command == "prune" => all = true,
            "--missing-repos" if command == "prune" => missing_repos = true,
            "--days" if command == "prune" => {
                days = args.next().ok_or("Missing days")?.parse()?;
                days_set = true;
            }
            "--repo" => repo = Some(args.next().ok_or("Missing --repo path")?),
            _ if arg.starts_with("--repo=") => repo = Some(&arg[7..]),
            _ if command == "prune" && arg.starts_with("--days=") => {
                days = arg[7..].parse()?;
                days_set = true;
            }
            _ if arg.starts_with('-') => return Err("Unknown recovery flag".into()),
            _ => pos.push(arg),
        }
    }
    let checkout_scope = if all || missing_repos {
        None
    } else if let Some(path) = repo {
        Some(root(Path::new(path)).map_err(|_| "Invalid --repo path")?)
    } else {
        root(Path::new(".")).ok()
    };
    let repo_scope = checkout_scope
        .as_deref()
        .map(canonical_repo_root)
        .transpose()?;
    if command == "prune" {
        if !pos.is_empty()
            || apply && !missing_repos
            || all && (repo.is_some() || missing_repos)
            || missing_repos && (repo.is_some() || days_set)
            || !all && !missing_repos && repo_scope.is_none()
            || days > 36500
        {
            return Err(
                "Run prune in a Git checkout or specify --repo <path>, --all, or --missing-repos."
                    .into(),
            );
        }
        if missing_repos {
            return prune_missing(&mut history::drain(home)?.0, apply);
        }
        if checkout_scope != repo_scope {
            return Err(
                "Shared checkpoints require --repo with the main checkout for age pruning.".into(),
            );
        }
        return prune(&mut history::drain(home)?.0, repo_scope.as_deref(), days);
    }
    if command == "fork" && pos.len() != 2 {
        return Err("Usage: umbra fork <ref-or-id> <target-dir>".into());
    }
    if pos.is_empty() || pos.len() > 2 || command == "rewind" && pos.len() != 1 {
        return Err("Expected a checkpoint ID or ref".into());
    }
    let (db, _) = history::drain(home)?;
    let cp = resolve(
        &db,
        repo_scope.as_deref(),
        checkout_scope.as_deref(),
        pos[0],
    )?;
    let work_dir = match (checkout_scope.as_deref(), repo_scope.as_deref()) {
        (Some(c), Some(r)) if r == cp.repo => c,
        _ => cp.repo.as_path(),
    };
    match command {
        "fork" => {
            let target = std::path::absolute(pos[1])?;
            if target.symlink_metadata().is_ok() {
                return Err("Target directory already exists".into());
            }
            git(
                work_dir,
                &[
                    "worktree",
                    "add",
                    "--detach",
                    target.to_str().ok_or("Invalid target")?,
                    &cp.sha,
                ],
            )?;
            println!(
                "Created detached worktree at {} from {} ({}).",
                target.display(),
                cp.name,
                &cp.sha[..8]
            );
        }
        "diff-turn" => {
            let other = if pos.len() == 2 {
                resolve(&db, Some(&cp.repo), Some(work_dir), pos[1])?.tree
            } else {
                working(work_dir)?
            };
            let diff = git(
                work_dir,
                &[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    &cp.tree,
                    &other,
                    "--",
                ],
            )?;
            if !diff.is_empty() {
                println!("{diff}")
            }
        }
        "rewind" => {
            if apply && checkout_scope.is_none() {
                return Err("Run rewind --apply in the target checkout or specify --repo.".into());
            }
            if root(work_dir)? != work_dir {
                return Err("Checkpoint object or checkout does not match its record".into());
            }
            let current = working(work_dir)?;
            if current == cp.tree {
                println!("Working tree already matches checkpoint.")
            } else if apply {
                let target_cp = Point {
                    repo: work_dir.to_owned(),
                    name: cp.name,
                    tree: cp.tree,
                    sha: cp.sha,
                };
                restore(
                    &target_cp,
                    &current,
                    check_target(work_dir, &target_cp.tree)?,
                )?
            } else {
                check_target(work_dir, &cp.tree)?;
                println!(
                    "Dry run (pass --apply to restore working tree):\n{}",
                    git(
                        work_dir,
                        &["diff", "--no-ext-diff", "--stat", &current, &cp.tree, "--"]
                    )?
                )
            }
        }
        _ => unreachable!(),
    }
    Ok(())
}
