//! Managed, opt-in checks. Followers only join live jobs. Ownership, grants
//! and input fingerprints are rechecked before evidence is published.
mod execution;
mod plan;
mod resources;
use crate::{
    Result, grants,
    store::{self, Scope, now},
};
use plan::Plan;
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::{Value, json};
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn random(len: usize) -> Result<String> {
    let mut bytes = vec![0; len];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}
fn regular(path: &Path) -> Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let f = File::from(open(
        path,
        OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    if !f.metadata()?.is_file() {
        return Err("expected ordinary file".into());
    }
    Ok(f)
}
fn write_file(path: &Path, bytes: &[u8], exec: bool) -> Result<()> {
    fs::create_dir_all(path.parent().ok_or("missing parent")?)?;
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(if exec { 0o700 } else { 0o600 })
        .open(path)?
        .write_all(bytes)?;
    Ok(())
}
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Result<Self> {
        let dir = std::env::temp_dir()
            .canonicalize()?
            .join(format!("umbra-check-{}", random(16)?));
        fs::DirBuilder::new().mode(0o700).create(&dir)?;
        let s = Self(dir);
        fs::create_dir(s.0.join("suite"))?;
        Ok(s)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Request<'a> {
    host: &'a str,
    profile: Option<&'a str>,
    fresh: bool,
    resource: Option<String>,
    include: Vec<&'a str>,
    npm: Vec<&'a str>,
    postgres: bool,
    targets: Vec<&'a str>,
}
impl<'a> Request<'a> {
    fn parse(args: &[&'a str], trust: bool) -> Result<Self> {
        let mut r = Self {
            host: "human",
            profile: None,
            fresh: false,
            resource: None,
            include: vec![],
            npm: vec![],
            postgres: false,
            targets: vec![],
        };
        let mut iter = args.iter().copied();
        while let Some(k) = iter.next() {
            let (k, val) = if k.starts_with("--") {
                k.split_once('=').map_or((k, None), |(a, b)| (a, Some(b)))
            } else {
                (k, None)
            };
            let mut next = || {
                val.or_else(|| iter.next())
                    .filter(|s| !s.is_empty() && !s.starts_with('-'))
                    .ok_or("missing argument")
            };
            match k {
                "--host" => r.host = next()?,
                "--fresh" if !trust && val.is_none() => r.fresh = true,
                "--resource" if !trust => {
                    let name = next()?;
                    if name.len() > 32
                        || !name
                            .bytes()
                            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                    {
                        return Err("invalid resource".into());
                    }
                    r.resource = Some(grants::hash(json!([name])));
                }
                "--include" if trust => r.include.push(next()?),
                "--npm" if trust => r.npm.push(next()?),
                "--postgres" if trust && val.is_none() => r.postgres = true,
                "node" | "go" | "python" if r.profile.is_none() => r.profile = Some(k),
                x if trust && r.profile.is_some() && !x.starts_with('-') => r.targets.push(x),
                _ => return Err("invalid test option".into()),
            }
        }
        if !matches!(
            r.host,
            "human" | "codex" | "antigravity" | "claude" | "hermes"
        ) || trust && r.profile.is_none()
            || r.postgres && r.profile != Some("go")
            || !r.npm.is_empty() && r.profile != Some("node")
            || !r.include.is_empty() && !matches!(r.profile, Some("node" | "go"))
        {
            return Err("invalid test profile or resource".into());
        }
        r.include.sort_unstable();
        r.include.dedup();
        Ok(r)
    }
}
fn permissions(db: &Connection, scope: &Scope) -> Result<Value> {
    let raw: Option<Option<String>> = db
        .query_row(
            "SELECT trusted FROM config WHERE project=? AND mode='managed'",
            [&scope.project],
            |r| r.get(0),
        )
        .optional()?;
    let grants = grants::decode(&raw.ok_or("managed mode required")?.unwrap_or_default())?;
    if !grants.is_object() {
        return Err("invalid approval store".into());
    }
    Ok(grants)
}
pub fn run(home: &Path, user: &Path, cmd: &str, args: &[&str]) -> Result<Value> {
    // Only the parent links a receipt to Predict. A conversation identifier
    // must never become an ownership key, grant, worker argv or suite input.
    let mut forwarded = Vec::new();
    let mut iter = args.iter().copied();
    let mut attributed = false;
    while let Some(arg) = iter.next() {
        if arg == "--session" && cmd == "check" {
            if attributed
                || iter
                    .next()
                    .is_none_or(|v| v.is_empty() || v.starts_with('-'))
            {
                return Err("invalid session".into());
            }
            attributed = true;
        } else {
            forwarded.push(arg);
        }
    }
    let args = &forwarded;
    let req = Request::parse(args, cmd == "trust")?;
    if cmd == "check" {
        // Keep the supervising process alive to reap children on CLI disconnect.
        let mut worker = Command::new(std::env::current_exe()?);
        worker
            .env_clear()
            .env("HOME", user)
            .env("PATH", "/usr/bin:/bin")
            .env("UMBRA_HOME", home)
            .env("UMBRA_PREDICT", "off")
            .arg("__check")
            .arg(std::process::id().to_string())
            .args(args)
            .arg("--json");
        let out = crate::execute(worker, Duration::from_secs(900))?;
        let report: Value =
            serde_json::from_slice(&out.stdout).map_err(|_| "shared check worker unavailable")?;
        if let Some(err) = report["unavailable"].as_str() {
            return Err(err.into());
        }
        if report["exit"].as_i64().is_none() {
            return Err("invalid worker report".into());
        }
        return Ok(report);
    }
    if cmd != "trust" {
        return Err("invalid command".into());
    }
    let scope = Scope::at(&std::env::current_dir()?)?;
    let mut db = store::open(home, "live", store::uid())?;
    permissions(&db, &scope)?;
    let profile = req.profile.ok_or("profile required")?;
    let mut request = json!({"targets":req.targets,"include":req.include});
    if req.postgres {
        request["resources"] = json!({"postgres":resources::IMAGE})
    }
    if !req.npm.is_empty() {
        request["resources"] = json!({"npm":resources::pins(&scope,&req.npm)?})
    }
    let plan = Plan::new(&scope, profile, &request, None)?;
    if !req.npm.is_empty() {
        let scratch = Scratch::new()?;
        resources::stage(user, &request["resources"]["npm"], &scratch.0)?;
    }
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let mut grants = permissions(&tx, &scope)?;
    // A revoke followed by identical reapproval can occur between heartbeats.
    // Fence workers and followers by approval instance as well as input identity.
    grants[profile] = plan.grant.clone();
    grants[profile]["approval_id"] = json!(random(16)?);
    if tx.execute(
        "UPDATE config SET trusted=? WHERE project=? AND mode='managed'",
        params![grants.to_string(), scope.project],
    )? != 1
    {
        return Err("managed mode required".into());
    }
    tx.commit()?;
    let mut report =
        json!({"trusted":scope.head,"profile":profile,"targets":plan.grant["targets"]});
    if !req.include.is_empty() {
        report["include"] = json!(req.include)
    }
    for key in ["postgres", "npm"] {
        if let Some(v) = request["resources"].get(key) {
            report[key] = v.clone()
        }
    }
    Ok(report)
}
fn attached(pid: u32) -> bool {
    pid > 1 && rustix::process::getppid().is_some_and(|p| p.as_raw_nonzero().get() as u32 == pid)
}
pub fn worker(home: &Path, user: &Path, args: &[&str]) -> Result<Value> {
    let (pid, args) = args.split_first().ok_or("missing parent")?;
    let pid = pid.parse()?;
    if !attached(pid) {
        return Err("CLI disconnected".into());
    }
    let req = Request::parse(args, false)?;
    let scope = Scope::at(&std::env::current_dir()?)?;
    let mut db = store::open(home, "live", store::uid())?;
    let approvals = permissions(&db, &scope)?;
    let mut profiles = vec![];
    if let Some(p) = req.profile {
        if approvals[p].is_null() {
            return Err("untrusted profile".into());
        }
        profiles.push(p)
    } else {
        let (_, current) = grants::profiles(&db, &scope)?;
        for (k, v) in approvals.as_object().unwrap() {
            if v.get("include").is_some() || v.get("head").is_none_or(|x| x == &scope.head) {
                if !current.contains(k) {
                    return Err(
                        "review changed inputs or select a current profile explicitly".into(),
                    );
                }
                profiles.push(k)
            }
        }
    }
    if profiles.is_empty() {
        return Err("no approved profiles for this revision".into());
    }
    let mut reports = vec![];
    for profile in profiles {
        let job = Job {
            scope: &scope,
            user,
            req: &req,
            profile,
            approval: &approvals[profile],
            pid,
        };
        reports.push(job.check(&mut db)?);
    }
    if reports.len() == 1 {
        return Ok(reports.remove(0));
    }
    let exit = reports
        .iter()
        .filter_map(|v| v["exit"].as_i64())
        .max()
        .unwrap_or(2);
    Ok(json!({"results":reports,"exit":exit}))
}
struct Job<'a> {
    scope: &'a Scope,
    user: &'a Path,
    req: &'a Request<'a>,
    profile: &'a str,
    approval: &'a Value,
    pid: u32,
}
impl Job<'_> {
    fn authorized(&self, db: &Connection) -> bool {
        attached(self.pid)
            && permissions(db, self.scope).is_ok_and(|g| g[self.profile] == *self.approval)
    }
    fn plan(&self, dest: Option<&Path>) -> Result<Plan> {
        let plan = Plan::new(self.scope, self.profile, self.approval, dest)?;
        if self.approval["key"] != plan.grant["key"]
            || self.approval["runtime"] != plan.grant["runtime"]
        {
            return Err("untrusted inputs. Review the suite before authorizing it.".into());
        }
        Ok(plan)
    }
    fn check(&self, db: &mut Connection) -> Result<Value> {
        let scratch = Scratch::new()?;
        let dest = scratch.0.join("suite");
        let plan = self.plan(Some(&dest))?;
        let scope = self.scope;
        let postgres = self.approval["resources"].get("postgres").is_some();
        let limit = Duration::from_secs(if postgres {
            420
        } else if self.profile == "python" {
            60
        } else {
            180
        });
        let key = grants::hash(json!([
            scope.project,
            self.profile,
            scope.head,
            plan.grant["key"],
            self.approval["approval_id"],
            self.req.resource
        ]));
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let t = now()?;
        tx.execute(
            "UPDATE jobs SET state='abandoned',code=2 WHERE state='running' AND (seen<? OR seen>?)",
            [t - 10., t + 1.],
        )?;
        if !self.authorized(&tx) {
            return Err("profile revoked or CLI disconnected".into());
        }
        let peer: Option<i64> = if self.req.fresh {
            None
        } else {
            tx.query_row(
                "SELECT id FROM jobs WHERE key=? AND state='running'",
                [&key],
                |r| r.get(0),
            )
            .optional()?
        };
        let start = Instant::now();
        if let Some(id) = peer {
            tx.commit()?;
            loop {
                thread::sleep(Duration::from_millis(80));
                let (report, seen) = receipt(db, id, Source::Observed)?;
                if !self.authorized(db)
                    || start.elapsed() > limit + Duration::from_secs(5)
                    || !(-1.0..=10.0).contains(&(now()? - seen))
                {
                    return Err("shared evidence expired".into());
                }
                if report["state"] != "running" {
                    self.plan(None)?;
                    if !self.authorized(db) {
                        return Err("profile revoked".into());
                    }
                    return Ok(report);
                }
            }
        }
        if let Some(resource) = &self.req.resource
            && tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM jobs WHERE resource=? AND state='running')",
                [resource],
                |r| r.get::<_, bool>(0),
            )?
        {
            return Err("resource busy, retry later".into());
        }
        let key = if self.req.fresh {
            grants::hash(json!([key, random(16)?]))
        } else {
            key
        };
        tx.execute(
            "INSERT INTO jobs(project,key,host,base,started,seen,state,resource,profile)
             VALUES(?,?,?,?,?,?,'running',?,?)",
            params![
                scope.project,
                key,
                self.req.host,
                scope.head,
                t,
                t,
                self.req.resource,
                self.profile
            ],
        )?;
        let id = tx.last_insert_rowid();
        tx.commit()?;
        let pulse = |cleaning: bool| -> Result<()> {
            let t = now()?;
            let alive = db.execute(
                "UPDATE jobs SET seen=? WHERE id=? AND state='running' AND seen BETWEEN ? AND ?",
                params![t, id, t - 10., t + 1.],
            )?;
            if !cleaning && (alive != 1 || start.elapsed() > limit || !self.authorized(db)) {
                return Err("check lost ownership or timed out".into());
            }
            Ok(())
        };
        let run = (|| -> Result<execution::Outcome> {
            if self.profile != "python" {
                plan.materialize(scope, &dest, &|| pulse(false))?;
            }
            if let Some(pins) = self.approval["resources"].get("npm") {
                resources::stage(self.user, pins, &scratch.0)?;
            }
            let execute = |url: Option<&str>| {
                self.plan(None)?;
                pulse(false)?;
                execution::suite(self, &plan, &scratch.0, url, &|| pulse(false))
            };
            let outcome = if postgres {
                resources::postgres(self.user, &pulse, |url| execute(Some(url)))
            } else {
                execute(None)
            }?;
            self.plan(None)?;
            pulse(false)?;
            Ok(outcome)
        })();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let t = now()?;
        let mut outcome = run.unwrap_or_default();
        if !self.authorized(&tx) {
            outcome = execution::Outcome {
                state: "abandoned",
                ..Default::default()
            }
        }
        let updated = tx.execute(
            "UPDATE jobs SET state=?,code=?,tests=?,skipped=?,seen=?
             WHERE id=? AND state='running' AND seen BETWEEN ? AND ?",
            params![
                outcome.state,
                outcome.code,
                outcome.tests,
                outcome.skipped,
                t,
                id,
                t - 10.,
                t + 1.
            ],
        )?;
        if updated != 1 {
            return Err("lost ownership".into());
        }
        if outcome.state == "failed" {
            tx.execute(
                "INSERT INTO failures VALUES(?,?,?,?)",
                params![id, scope.tree, scope.branch, outcome.points.to_string()],
            )?;
        }
        let report = receipt(&tx, id, Source::Executed)?.0;
        tx.commit()?;
        Ok(report)
    }
}
enum Source {
    Observed,
    Executed,
}
impl Source {
    fn label(self) -> &'static str {
        match self {
            Self::Observed => "observed",
            Self::Executed => "executed",
        }
    }
}
/// Only completed runs owned by this invocation can supply learning evidence.
pub(crate) struct Executed<'a>(&'a Value);
impl<'a> Executed<'a> {
    pub fn from_report(v: &'a Value) -> Option<Self> {
        let valid = |row: &Value| {
            row["source"] == Source::Executed.label()
                && row["id"].as_i64().is_some_and(|x| x > 0)
                && row["state"]
                    .as_str()
                    .is_some_and(|s| matches!(s, "failed" | "passed" | "invalid" | "skipped"))
        };
        let ok = match v.get("results") {
            None => valid(v),
            Some(rows) => {
                v.get("source").is_none()
                    && rows
                        .as_array()
                        .is_some_and(|a| !a.is_empty() && a.iter().all(valid))
            }
        };
        ok.then_some(Self(v))
    }
    pub fn report(self) -> &'a Value {
        self.0
    }
}
#[test]
fn evidence_requires_execution() {
    let run = json!({"id":1,"source":"executed","state":"passed"});
    assert!(Executed::from_report(&run).is_some());
    for source in ["observed", "", "unknown"] {
        let other = json!({"id":2,"source":source,"state":"passed"});
        assert!(Executed::from_report(&json!({"results":[run,other]})).is_none());
    }
    assert!(Executed::from_report(&json!({"results":[]})).is_none());
}
fn receipt(db: &Connection, id: i64, source: Source) -> Result<(Value, f64)> {
    let source = source.label();
    Ok(db.query_row(
        "SELECT profile,state,code,tests,skipped,seen FROM jobs WHERE id=?",
        [id],
        |r| {
            let report = json!({
                "id":id,
                "profile":r.get::<_,String>(0)?,
                "source":source,
                "state":r.get::<_,String>(1)?,
                "exit":r.get::<_,Option<i64>>(2)?.unwrap_or(2),
                "tests":r.get::<_,Option<i64>>(3)?,
                "skipped":r.get::<_,Option<i64>>(4)?
            });
            Ok((report, r.get(5)?))
        },
    )?)
}

#[test]
fn permissions_are_profile_specific() {
    for args in [
        &["python", "--include", "src"][..],
        &["python", "--npm", "demo"],
        &["node", "--postgres"],
        &["go", "--npm", "demo"],
        &["--fresh", "node"],
        &["--host", "bogus", "node"],
    ] {
        assert!(Request::parse(args, true).is_err());
    }
    for args in [
        &["python", "--resource", ""][..],
        &["--resource", "bad/path"],
        &["--include", "src"],
        &["node", "--npm", "demo"],
        &["go", "--postgres"],
        &["python", "test.py"],
    ] {
        assert!(Request::parse(args, false).is_err());
    }
}
