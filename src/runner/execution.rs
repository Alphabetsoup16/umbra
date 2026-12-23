//! Run approved tools without inheriting client environment or forwarding test text.
use super::*;
use rustix::process::{Pid, Signal, WaitIdOptions, kill_process_group, waitid};
use std::{
    collections::{BTreeMap, BTreeSet},
    os::unix::process::CommandExt,
    sync::mpsc,
};

pub(super) struct Outcome {
    pub state: &'static str,
    pub code: i64,
    pub tests: Option<i64>,
    pub skipped: Option<i64>,
    pub points: Value,
}
impl Default for Outcome {
    fn default() -> Self {
        Self {
            state: "invalid",
            code: 2,
            tests: None,
            skipped: None,
            points: json!([]),
        }
    }
}

pub(super) fn supervised(
    mut cmd: Command,
    suite: bool,
    limit: Duration,
    max: usize,
    pulse: &dyn Fn() -> Result<()>,
) -> Result<(i32, Vec<u8>)> {
    pulse()?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()?;
    let group = Pid::from_raw(child.id() as i32).ok_or("invalid child")?;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(crate::read_bounded(stdout, max));
    });
    let start = Instant::now();
    let result = (|| -> Result<(i32, Vec<u8>)> {
        let mut data = None;
        loop {
            if start.elapsed() >= limit {
                return Err("test command timed out".into());
            }
            if data.is_none() {
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(bytes) => data = Some(bytes?),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(_) => return Err("test pipe disconnected".into()),
                }
            }
            if data.is_some() {
                // Leave the leader waitable until group cleanup. Reaping it first
                // allows the numeric group id to be reused by an unrelated process.
                let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
                if let Some(status) = waitid(rustix::process::WaitId::Pid(group), options)? {
                    return Ok((status.exit_status().unwrap_or(2), data.take().unwrap()));
                }
                thread::sleep(Duration::from_millis(20))
            }
            pulse()?;
        }
    })();
    // Test helpers must stop with their suite, including normal failure.
    // A successful runtime launch (e.g. Rancher) has its own lifecycle.
    if suite || result.is_err() {
        let _ = kill_process_group(group, Signal::KILL);
    }
    child.wait()?;
    result
}

fn number(v: &Value) -> Result<i64> {
    v.as_i64()
        .filter(|x| (0..=i32::MAX as i64).contains(x))
        .ok_or_else(|| "invalid test counts".into())
}
struct Counts {
    code: i32,
    tests: i64,
    skipped: i64,
    details: Value,
}
fn node(code: i32, out: &[u8], n: usize) -> Result<Counts> {
    let v: Value = serde_json::from_slice(out)?;
    let tests = number(&v["tests"])?;
    let skipped = number(&v["skipped"])? + number(&v["todo"])?;
    let code = if code != 0 || v["success"] != true || number(&v["failed"])? != 0 {
        1
    } else if number(&v["files"])? != n as i64
        || number(&v["cancelled"])? != 0
        || number(&v["passed"])? != tests
    {
        2
    } else {
        0
    };
    Ok(Counts {
        code,
        tests,
        skipped,
        details: v["failures"].clone(),
    })
}
fn go(code: i32, out: &[u8], mut required: BTreeSet<String>) -> Result<Counts> {
    let mut tests = 0;
    let mut skipped = 0;
    let mut started = BTreeSet::new();
    let mut ended = BTreeSet::new();
    let mut failed = code != 0;
    let mut failures = vec![];
    for line in out.split_inclusive(|b| *b == b'\n') {
        let event: Value = serde_json::from_slice(line)?;
        let action = event["Action"].as_str().ok_or("missing Go action")?;
        let name = event["Test"].as_str().filter(|s| !s.is_empty());
        if matches!(action, "fail" | "build-fail") {
            failed = true;
            if let Some(name) = name
                && failures.len() < 5
            {
                let value = json!(name.split('/').next());
                if !failures.contains(&value) {
                    failures.push(value)
                }
            }
        }
        if let Some(name) = name {
            if action == "skip" {
                skipped += 1
            }
            if !name.contains('/') && matches!(action, "pass" | "fail" | "skip") {
                if let Some(pkg) = event["Package"].as_str() {
                    required.remove(pkg);
                }
                tests += 1
            }
        } else if matches!(action, "start" | "pass" | "skip" | "fail") {
            let package = event["Package"]
                .as_str()
                .ok_or("missing Go package")?
                .to_owned();
            if action == "start" {
                started.insert(package);
            } else {
                ended.insert(package);
            }
        }
    }
    let code = if failed {
        1
    } else if !required.is_empty() || started.is_empty() || started != ended {
        2
    } else {
        0
    };
    Ok(Counts {
        code,
        tests,
        skipped,
        details: json!(failures),
    })
}
pub(super) fn suite(
    job: &Job,
    plan: &Plan,
    dir: &Path,
    url: Option<&str>,
    pulse: &dyn Fn() -> Result<()>,
) -> Result<Outcome> {
    let dest = dir.join("suite");
    if plan.program != grants::identity(job.profile)? {
        return Err("changed executable".into());
    }
    let exe = plan.program[0].as_str().ok_or("missing test tool")?;
    let targets: Vec<String> = serde_json::from_value(plan.grant["targets"].clone())?;
    // Go reads the mode file before scheduling background telemetry. An
    // environment override alone can leave a recreated scratch HOME behind.
    #[cfg(target_os = "macos")]
    if job.profile == "go" {
        let telemetry = dir.join("Library/Application Support/go/telemetry");
        fs::create_dir_all(&telemetry)?;
        fs::write(telemetry.join("mode"), "off\n")?;
    }
    let command = || {
        let mut cmd = Command::new(exe);
        cmd.current_dir(&dest)
            .env_clear()
            .env("HOME", dir)
            .env("PATH", "/usr/bin:/bin")
            .env("LC_ALL", "C");
        if job.profile != "python" {
            cmd.env("PATH", "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin")
                .env("TMPDIR", dir)
                .env("LANG", "en_US.UTF-8");
        }
        if job.profile == "go" {
            cmd.envs([
                ("GOTOOLCHAIN", "local"),
                ("GOENV", "off"),
                ("GOPROXY", "off"),
                ("GOSUMDB", "off"),
                ("GOWORK", "off"),
                ("GOVCS", "*:off"),
                ("GOMAXPROCS", "2"),
                ("GOTELEMETRY", "off"),
            ])
            .env("GOCACHE", job.user.join("Library/Caches/go-build"))
            .env("GOMODCACHE", job.user.join("go/pkg/mod"));
            if let Some(url) = url {
                cmd.env("DATABASE_URL", url);
            }
        }
        cmd
    };
    let run = |cmd| supervised(cmd, true, Duration::from_secs(185), 32 << 20, pulse);
    let mut cmd = command();
    let counts = match job.profile {
        "python" => {
            let receipt = dir.join("result");
            cmd.args(["-ISB", "-c", plan::unittest()])
                .arg(&receipt)
                .arg(std::process::id().to_string());
            let (code, _) = run(cmd)?;
            let mut bytes = vec![];
            regular(&receipt)?.take(8193).read_to_end(&mut bytes)?;
            if bytes.len() > 8192 {
                return Err("invalid receipt".into());
            }
            let (tests, skipped, details): (Value, Value, Value) = serde_json::from_slice(&bytes)?;
            Counts {
                code,
                tests: number(&tests)?,
                skipped: number(&skipped)?,
                details,
            }
        }
        "node" => {
            let reporter = dir.join("node-report.mjs");
            write_file(&reporter, grants::reporter("node").as_bytes(), false)?;
            if grants::self_test(
                job.profile,
                &plan.grant["targets"],
                plan.grant["include"]
                    .as_array()
                    .is_some_and(|paths| paths.iter().any(|v| v == "test")),
            ) {
                cmd.env("UMBRA_TEST_CLI", std::env::current_exe()?);
            }
            cmd.args(plan::NODE_ARGS)
                .arg(format!("--test-reporter={}", reporter.display()))
                .args(&targets);
            let (code, out) = run(cmd)?;
            node(code, &out, targets.len())?
        }
        "go" => {
            let mut inspect = command();
            inspect.args(["mod", "edit", "-json"]);
            let (code, out) = run(inspect)?;
            if code != 0 {
                return Err("invalid module".into());
            }
            let module: Value = serde_json::from_slice(&out)?;
            if module["Replace"].as_array().is_some_and(|rows| {
                rows.iter()
                    .any(|r| r["New"]["Version"].as_str().is_none_or(str::is_empty))
            }) {
                return Err("external Go replacement".into());
            }
            let mut verify = command();
            verify.args(["mod", "verify"]);
            if run(verify)?.0 != 0 {
                return Err("unverified modules".into());
            }
            cmd.args(plan::GO_ARGS).args(&targets);
            let (code, out) = run(cmd)?;
            // A wildcard may include helper packages. Every explicitly selected
            // package must contribute a top-level test, even alongside ./...
            let root = module["Module"]["Path"]
                .as_str()
                .ok_or("missing module path")?;
            let required = targets
                .iter()
                .filter(|s| *s != "./...")
                .map(|s| format!("{root}{}", &s[1..]))
                .collect();
            go(code, &out, required)?
        }
        _ => return Err("unsupported suite".into()),
    };
    if counts.skipped > i32::MAX as i64 {
        return Err("invalid counts".into());
    }
    let mut report = Outcome {
        tests: Some(counts.tests),
        skipped: Some(counts.skipped),
        ..Default::default()
    };
    if counts.code == 0 && counts.tests > 0 && counts.skipped == 0 {
        report.state = "passed";
        report.code = 0;
    } else if counts.code == 1 {
        report.state = "failed";
        report.code = 1;
        report.points = locations(job, plan, &counts.details).unwrap_or(json!([]));
    }
    Ok(report)
}
// Keep only locations backed by tracked sources. Never store test output or labels.
fn locations(job: &Job, plan: &Plan, details: &Value) -> Result<Value> {
    let safe = regex_lite::Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_./-]{0,159}$")?;
    let allowed = plan
        .paths()
        .filter(|p| safe.is_match(p) && !crate::store::excluded(p))
        .collect::<BTreeSet<_>>();
    let root = File::open(&job.scope.root)?;
    let mut sources = BTreeMap::new();
    let test = regex_lite::Regex::new(r"^Test[A-Za-z0-9_]{1,100}$")?;
    if job.profile == "go" {
        let mut size = 0;
        for p in allowed.iter().filter(|p| p.ends_with("_test.go")) {
            let code = crate::navigation::read(&root, p).unwrap_or_default();
            size += code.len();
            if size > 8 << 20 || sources.len() >= 250 {
                return Ok(json!([]));
            }
            sources.insert(*p, code);
        }
    }
    let mut points = vec![];
    for item in details.as_array().into_iter().flatten().take(5) {
        let (path, line) = if job.profile == "go" {
            let Some(name) = item.as_str().filter(|s| test.is_match(s)) else {
                continue;
            };
            let pattern = regex_lite::Regex::new(&format!(r"(?m)^func\s+{name}\s*\("))?;
            let mut hits = sources.iter().filter_map(|(p, s)| {
                pattern.find(s).map(|m| {
                    (
                        *p,
                        s[..m.start()].bytes().filter(|b| *b == b'\n').count() + 1,
                    )
                })
            });
            let Some(point) = hits.next() else { continue };
            if hits.next().is_some() {
                continue;
            }
            point
        } else {
            let Some(pair) = item.as_array().filter(|a| a.len() == 2) else {
                continue;
            };
            let Some(path) = pair[0].as_str().filter(|s| allowed.contains(s)) else {
                continue;
            };
            let Some(line) = pair[1].as_u64() else {
                continue;
            };
            if line == 0
                || line
                    > crate::navigation::read(&root, path)
                        .unwrap_or_default()
                        .lines()
                        .count() as u64
            {
                continue;
            }
            (path, line as usize)
        };
        let point = json!({"path":path,"line":line});
        if !points.contains(&point) {
            points.push(point)
        }
    }
    Ok(json!(points))
}
#[test]
fn nested_go_counts() {
    let events=b"{\"Action\":\"start\",\"Package\":\"p\"}\n{\"Action\":\"skip\",\"Test\":\"TestA/sub\"}\n{\"Action\":\"pass\",\"Test\":\"TestA\"}\n{\"Action\":\"pass\",\"Package\":\"p\"}\n";
    let got = go(0, events, BTreeSet::new()).unwrap();
    assert_eq!((got.tests, got.skipped), (1, 1));
}

#[test]
fn closed_stdout_does_not_imply_completion() -> Result<()> {
    let mut cmd = Command::new("/bin/sh");
    cmd.args(["-c", "exec >&-; sleep 0.1; exit 7"]);
    let (code, out) = supervised(cmd, true, Duration::from_secs(3), 128, &|| Ok(()))?;
    assert_eq!(code, 7);
    assert!(out.is_empty());
    Ok(())
}

#[test]
fn completed_suite_reaps_same_group_helpers() -> Result<()> {
    for exit in [0, 1] {
        let mut cmd = Command::new("/bin/sh");
        cmd.arg("-c")
            .arg(format!("sleep 10 >/dev/null 2>&1 & echo $!; exit {exit}"));
        let (code, out) = supervised(cmd, true, Duration::from_secs(3), 128, &|| Ok(()))?;
        assert_eq!(code, exit);
        let pid = String::from_utf8(out)?.trim().to_owned();
        crate::subprocess::tests::assert_helper_stopped(&pid)?;
    }
    Ok(())
}
