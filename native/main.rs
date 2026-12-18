//! Native Umbra operations in one executable.
#![forbid(unsafe_code)]
mod audit;
mod cli;
mod demo;
mod event;
mod grants;
mod history;
mod hooks;
mod learning;
mod lessons;
mod lifecycle;
mod navigation;
mod predict;
mod preferences;
mod recovery;
mod reports;
mod runner;
mod setup;
mod status;
mod store;
mod transcript;
mod writer;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
use serde_json::{Value, json};
use std::env;
use std::ffi::OsString;
use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::process::{self, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

fn category(mode: Option<&str>, testing: bool) -> &'static str {
    match mode {
        Some("off") => "off",
        Some("test") => "test",
        _ if testing => "test",
        _ => "",
    }
}

fn value(key: &str) -> Option<OsString> {
    env::var_os(key).filter(|s| !s.is_empty())
}

// Match the coordinator's 1 MiB per-stream limit. Never block on a full stderr pipe.
const LIMIT: usize = 1024 * 1024;
#[cfg(test)]
fn capture(stream: impl Read) -> io::Result<Vec<u8>> {
    read_bounded(stream, LIMIT)
}
fn read_bounded(stream: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    stream.take((limit + 1) as u64).read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(io::Error::other("ENOBUFS"));
    }
    Ok(data)
}

#[derive(Debug)]
struct Output {
    code: i32,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}
fn execute(cmd: Command, budget: Duration) -> io::Result<Output> {
    execute_with_limit(cmd, budget, LIMIT)
}
fn execute_with_limit(cmd: Command, budget: Duration, limit: usize) -> io::Result<Output> {
    execute_input(cmd, budget, limit, Stdio::null())
}
fn execute_input(
    mut cmd: Command,
    budget: Duration,
    limit: usize,
    input: Stdio,
) -> io::Result<Output> {
    let mut child = cmd
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let stdout_tx = tx.clone();
    let reader = thread::spawn(move || {
        let _ = stdout_tx.send((read_bounded(out, limit), true));
    });
    let other = thread::spawn(move || {
        let _ = tx.send((read_bounded(err, LIMIT), false));
    });
    let deadline = Instant::now() + budget;
    let mut run = || -> io::Result<Output> {
        let mut output = Vec::new();
        let mut errors = Vec::new();
        for _ in 0..2 {
            let (data, stdout) = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| io::Error::other("ETIMEDOUT"))?;
            if stdout {
                output = data?;
            } else {
                errors = data?;
            }
        }
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok(Output {
                    code: status.code().unwrap_or(2),
                    stdout: output,
                    stderr: errors,
                });
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err(io::Error::other("ETIMEDOUT"))
    };
    let result = run();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        let _ = reader.join();
        let _ = other.join();
    }
    result
}

fn launch() -> io::Result<i32> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let words = args.iter().map(String::as_str).collect::<Vec<_>>();
    let help = if words.len() > 2
        && words
            .iter()
            .take_while(|a| **a != "--")
            .any(|a| matches!(*a, "--help" | "-h"))
    {
        cli::help(&[words[0], "--help"])
    } else {
        cli::help(&words)
    };
    if let Some(text) = help {
        writeln!(io::stdout(), "{text}")?;
        return Ok(0);
    }
    if let ["demo", args @ ..] = words.as_slice() {
        return demo::run(args);
    }
    let Some(home) = value("HOME").map(PathBuf::from).filter(|p| p.is_absolute()) else {
        return Err(io::Error::other("invalid home"));
    };

    if matches!(words.as_slice(), ["setup", ..] | ["doctor", "--setup", ..]) {
        return Ok(setup::run(&home, &words).unwrap_or_else(|err| {
            eprintln!("Setup blocked. {err}");
            1
        }));
    }
    let store = match value("UMBRA_HOME").or_else(|| value("AGENT_MEMORY_HOME")) {
        Some(path) => {
            let p = PathBuf::from(path);
            if !p.is_absolute() || p.components().any(|c| c == std::path::Component::ParentDir) {
                return Err(io::Error::other("invalid home"));
            }
            // Resolve an existing parent alias once. Never follow a symlink at the store itself.
            match (
                p.parent().and_then(|dir| dir.canonicalize().ok()),
                p.file_name(),
            ) {
                (Some(dir), Some(name)) => dir.join(name),
                _ => p,
            }
        }
        None => home.join(".local/share/umbra"),
    };
    if let [cmd @ ("rewind" | "prune" | "fork" | "diff-turn"), rest @ ..] = words.as_slice() {
        return Ok(match recovery::run(&store, cmd, rest) {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("Error: {err}");
                if err.to_string().starts_with("Usage:") {
                    2
                } else {
                    1
                }
            }
        });
    }
    if let ["audit", args @ ..] = words.as_slice() {
        return Ok(audit::run(&store, args).unwrap_or_else(|_| {
            eprintln!(
                "Audit incomplete. Check the exact version, manifest or service availability."
            );
            2
        }));
    }
    if let ["transcript", opts @ ..] = words.as_slice() {
        return Ok(match transcript::run(opts) {
            Ok(()) => 0,
            Err(err) => {
                eprintln!("Error: {err}");
                1
            }
        });
    }
    let lab = ["UMBRA_LAB", "NODE_TEST_CONTEXT", "PYTEST_CURRENT_TEST"]
        .iter()
        .any(|key| value(key).is_some());
    let policy = category(env::var("UMBRA_PREDICT").ok().as_deref(), lab);
    if let ["hook", host @ ("codex" | "claude" | "antigravity"), event] = words.as_slice() {
        let prefix = read_bounded(io::stdin(), 8 * LIMIT);
        let ag = *host == "antigravity";
        let disabled = env::var("UMBRA_COORD").as_deref() == Ok("off");
        let Some(payload) = prefix
            .ok()
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .filter(Value::is_object)
        else {
            if *event == "PreToolUse" {
                println!(
                    "{}",
                    hooks::decision(ag, Some("Cannot verify malformed tool input."))
                );
            }
            return Ok(0);
        };
        if *event == "PreToolUse" {
            let reply = hooks::pre(&store, host, &payload).unwrap_or_else(|_| {
                hooks::decision(
                    ag,
                    Some("Cannot safely claim these paths. Verify the checkout and file types."),
                )
            });
            println!("{reply}");
            return Ok(0);
        }
        let session = payload[if ag { "conversationId" } else { "session_id" }]
            .as_str()
            .filter(|s| !s.is_empty())
            .unwrap_or("unknown-session");
        if *host == "claude"
            && (session == "unknown-session"
                || !payload["cwd"].is_string()
                || payload["agent_id"].is_string()
                || payload["hook_event_name"]
                    .as_str()
                    .is_some_and(|s| s != *event))
        {
            println!("{{}}");
            return Ok(0);
        }
        let cwd = payload["cwd"]
            .as_str()
            .or_else(|| payload["workspacePaths"][0].as_str())
            .map(PathBuf::from)
            .unwrap_or(env::current_dir()?);
        let turn = lifecycle::Turn {
            home: &store,
            host,
            session,
            event,
            payload: &payload,
            cwd,
            user: &home,
            policy,
            disabled,
        };
        let reply = turn.run().unwrap_or_else(|_| {
            eprintln!("Umbra hook could not record this event.");
            if ag && *event == "Stop" {
                serde_json::json!({"decision":"stop"})
            } else {
                serde_json::json!({})
            }
        });
        writeln!(io::stdout(), "{reply}")?;
        return Ok(0);
    }
    if matches!(words.as_slice(), ["sync"] | ["sync", "--import-duckdb"]) {
        let output = if words.len() == 2 {
            history::import(&store)
        } else {
            history::drain(&store).map(|(_, n)| serde_json::json!({"drained":n}))
        };
        return match output {
            Ok(value) => {
                writeln!(io::stdout(), "{value}")?;
                Ok(0)
            }
            Err(_) => {
                eprintln!(
                    "History verification failed. Check private storage, conflicting IDs and required tools. Source retained."
                );
                Ok(2)
            }
        };
    }
    if let Some(error) = cli::usage_error(&words) {
        eprintln!("Error: {error}");
        return Ok(2);
    }
    if matches!(
        words.as_slice(),
        ["predict", "--summary"]
            | ["predict", "--summary", "--json"]
            | ["predict", "--json", "--summary"]
    ) {
        match predict::inspect(&home, &store, policy, "--summary") {
            Ok(report) if report["mode"] == "shadow" => {
                if words.contains(&"--json") {
                    println!("{report}")
                } else {
                    println!("{}", reports::summary_text(&report))
                }
                return Ok(0);
            }
            _ => {
                eprintln!("Summary unavailable. Use a Git project with shadow collection enabled.");
                return Ok(2);
            }
        }
    }
    let compact = words
        .iter()
        .take_while(|a| **a != "--")
        .any(|a| *a == "--json");
    let mut request = vec![];
    let mut literal = false;
    for &w in &words {
        literal |= w == "--";
        if literal || w != "--json" {
            request.push(w)
        }
    }
    if matches!(
        request.first(),
        Some(&"map" | &"symbol" | &"verify" | &"structure")
    ) && let Some(i) = request.iter().position(|a| *a == "--repo")
    {
        let dir = std::path::Path::new(
            request
                .get(i + 1)
                .ok_or_else(|| io::Error::other("missing root"))?,
        );
        let root = store::git(dir, &["rev-parse", "--show-toplevel"])
            .map_err(|_| io::Error::other("repository required"))?;
        if env::current_dir()?.join(dir) != std::path::Path::new(&root) {
            return Err(io::Error::other("choose an exact repository root"));
        }
        env::set_current_dir(dir)?;
        request.drain(i..=i + 1);
    }
    if let [cmd @ ("papers" | "verify" | "structure"), opts @ ..] = request.as_slice() {
        return cli::plugin(&store, cmd, opts).map_err(|e| io::Error::other(e.to_string()));
    }

    if let [cmd, opts @ ..] = request.as_slice()
        && (matches!(*cmd, "why" | "stats" | "checkpoints")
            || (*cmd == "search"
                && opts
                    .iter()
                    .take_while(|s| **s != "--")
                    .any(|s| matches!(*s, "--history" | "--all"))))
    {
        return match history::query(&store, cmd, opts, compact) {
            Ok(text) => {
                io::stdout().write_all(text.as_bytes())?;
                Ok(0)
            }

            Err(err) => {
                eprintln!("History unavailable {err}");
                Ok(2)
            }
        };
    }
    if let ["isolate", opts @ ..] = request.as_slice() {
        return Ok(match cli::isolate(&home, &store, opts) {
            Ok(v) => {
                println!("{v}");
                0
            }
            Err(e) => {
                println!("{}", serde_json::json!({"unavailable":e.to_string()}));
                2
            }
        });
    }
    let native = match request.as_slice() {
        ["event", args @ ..] => Some(event::run(&store, &home, policy, args)),
        ["__check", args @ ..] => Some(runner::worker(&store, &home, args)),
        [cmd @ ("check" | "trust"), args @ ..] => {
            Some(runner::run(&store, &home, cmd, args).inspect(|v| {
                if *cmd == "check" {
                    event::receipt(&store, &home, policy, args, v);
                }
            }))
        }

        ["search", opts @ ..]
            if opts
                .iter()
                .take_while(|s| **s != "--")
                .any(|s| *s == "--evidence") =>
        {
            Some(cli::evidence(&store, opts))
        }
        [cmd @ ("recall" | "learn"), opts @ ..] if !compact => {
            Some(lessons::run(&store, cmd, opts))
        }
        ["lessons", opts @ ..] => Some(lessons::run(&store, "lessons", opts)),
        ["symbol", opts @ ..] => Some(navigation::scan(opts, false)),
        ["search", opts @ ..] => Some(navigation::scan(opts, true)),
        ["mode", setting @ ("managed" | "advisory" | "off")] => {
            Some(store::configure(&store, setting))
        }
        [cmd @ ("claim" | "guard" | "release" | "recover"), opts @ ..]
            if !words.contains(&"--") =>
        {
            Some(writer::run(&store, cmd, opts))
        }
        ["map", opts @ ..] => Some(cli::map(opts)),
        ["status" | "doctor", opts @ ..] => {
            let mut report = status::read(&store, request[0] == "doctor", opts);
            if request[0] == "status"
                && store.join("predict/state.sqlite").is_file()
                && let Ok(status) = &mut report
                && let Ok(progress) = predict::inspect(&home, &store, policy, "--progress")
                && progress["state"].is_string()
            {
                status["assistance"] = progress;
            }
            Some(report)
        }
        ["review"] => Some(cli::review(None)),
        ["review", symbol] => Some(cli::review(Some(symbol))),
        ["sweep"] | ["sweep", "--apply"] => Some(store::sweep(&store, request.len() == 2)),
        ["predict"]
        | [
            "predict",
            "--why" | "--stats" | "--readiness" | "--replay" | "--research" | "--preferences"
            | "--off" | "--auto" | "--shadow" | "--forget",
        ] => Some(predict::inspect(
            &home,
            &store,
            policy,
            request.get(1).copied().unwrap_or(""),
        )),
        _ => None,
    };
    let reply = match native {
        Some(Ok(reply)) => reply,
        Some(Err(e)) => {
            println!("{}", json!({"unavailable":e.to_string()}));
            return Ok(2);
        }
        None => {
            eprintln!("Invalid arguments. Run umbra --help.");
            return Ok(2);
        }
    };
    if reply.is_object() || reply.is_array() {
        if !compact && request.first() == Some(&"status") {
            status::print_status(&reply);
        } else if !compact && request.first() == Some(&"search") {
            let mut out = io::stdout().lock();
            for row in reply["matches"].as_array().into_iter().flatten() {
                if row["id"].is_number() {
                    write!(
                        out,
                        "check {} {} failed tests {}",
                        row["id"],
                        row["profile"].as_str().unwrap_or_default(),
                        row["tests"]
                    )?;
                    for point in row["locations"].as_array().into_iter().flatten() {
                        write!(
                            out,
                            " {}:{}",
                            point["path"].as_str().unwrap_or_default(),
                            point["line"]
                        )?
                    }
                    writeln!(out)?;
                    continue;
                }
                writeln!(
                    out,
                    "{}:{} {}",
                    row["path"].as_str().unwrap_or_default(),
                    row["line"],
                    row["kind"].as_str().unwrap_or_default()
                )?;
            }
            writeln!(out, "{}", reply["scope"].as_str().unwrap_or_default())?;
            if reply["partial"] == true || reply["truncated"] == true {
                writeln!(out, "Partial results. Narrow the query.")?;
            }
        } else if !compact && request.first() == Some(&"lessons") {
            for row in reply.as_array().into_iter().flatten() {
                let get = |k: &str| row[k].as_str().unwrap_or_default();
                let text = format!("{} [{}] {}", get("id"), get("kind"), get("text"))
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                if text.chars().count() > 400 {
                    println!("{}…", text.chars().take(399).collect::<String>())
                } else {
                    println!("{text}")
                }
            }
        } else if compact || matches!(request.first(), Some(&"recall" | &"learn")) {
            writeln!(io::stdout(), "{reply}")?;
        } else {
            writeln!(io::stdout(), "{reply:#}")?;
        }
        return Ok(if reply["blocked"].is_string() {
            2
        } else {
            reply["exit"].as_i64().unwrap_or(0) as i32
        });
    }
    Err(io::Error::other("invalid report"))
}

fn main() {
    process::exit(launch().unwrap_or_else(|err| {
        eprintln!("Umbra coordination unavailable {err}");
        2
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolation_precedence() {
        for lab in [true, false] {
            assert_eq!(category(Some("off"), lab), "off");
            assert_eq!(category(Some("test"), lab), "test");
            for mode in [None, Some(""), Some("shadow"), Some("private")] {
                assert_eq!(category(mode, lab), if lab { "test" } else { "" });
            }
        }
    }
    #[test]
    fn bounded_output() {
        assert_eq!(capture(vec![1; LIMIT].as_slice()).unwrap().len(), LIMIT);
        assert!(capture(io::repeat(1)).is_err());
    }
    #[test]
    fn timeout_reaps_child() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("3");
        assert_eq!(
            execute(cmd, Duration::from_millis(25))
                .unwrap_err()
                .to_string(),
            "ETIMEDOUT"
        );
    }
}
