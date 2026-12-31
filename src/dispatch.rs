//! Resolve the invocation and route it without starting a daemon.
mod hook;
use super::*;
pub(super) fn launch() -> io::Result<i32> {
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

    if let ["update", opts @ ..] = words.as_slice() {
        return Ok(update::run(&home, opts).map(|_| 0).unwrap_or_else(|err| {
            eprintln!("Update failed. {err}");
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
    if matches!(words.as_slice(), ["setup", ..] | ["doctor", "--setup", ..]) {
        return Ok(setup::run(&home, &store, &words).unwrap_or_else(|err| {
            eprintln!("Setup blocked. {err}");
            1
        }));
    }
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
        return hook::handle(&home, &store, host, event, policy);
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
                    println!("{}", predict::reports::summary_text(&report))
                }
                return Ok(0);
            }
            _ => {
                eprintln!(
                    "Summary unavailable. Run umbra status in a Git checkout and check for paused or excluded collection."
                );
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
        ["symbol", opts @ ..]
            if compact
                && env::var("UMBRA_LAB").as_deref() == Ok("1")
                && env::var("UMBRA_PREDICT").as_deref() == Ok("test") =>
        {
            Some(navigation::shadow_symbols(opts))
        }
        ["symbol", opts @ ..] => Some(navigation::scan(opts, false)),
        ["search", opts @ ..] => Some(navigation::scan(opts, true)),
        ["mode", setting @ ("managed" | "advisory" | "off")] => {
            Some(predict::configure_project(&store, setting))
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
                && let Ok(status) = &mut report
            {
                status["assistance"] = if status["mode"] == "off" || policy == "off" {
                    serde_json::json!({"state":"off"})
                } else {
                    match predict::inspect(&home, &store, policy, "--progress") {
                        Ok(p) if p["state"].is_string() => p,
                        Ok(p) if p["mode"] == "excluded" => serde_json::json!({"state":"excluded"}),
                        _ => serde_json::json!({"state":"unavailable"}),
                    }
                };
            }
            Some(report)
        }
        ["review"] => Some(cli::review(None)),
        ["review", symbol] => Some(cli::review(Some(symbol))),
        ["sweep"] | ["sweep", "--apply"] => Some(store::sweep(&store, request.len() == 2)),
        ["predict", "--dashboard"] => Some(predict::reports::dashboard::report(&store)),
        ["predict"]
        | [
            "predict",
            "--why" | "--stats" | "--readiness" | "--replay" | "--research" | "--preferences"
            | "--off" | "--auto" | "--shadow" | "--forget" | "--context-on" | "--context-off",
        ] => Some(predict::inspect(
            &home,
            &store,
            policy,
            request.get(1).copied().unwrap_or(""),
        )),
        _ => None,
    };
    let mut reply = match native {
        Some(Ok(reply)) => reply,
        Some(Err(e)) => {
            if !compact && request.first() == Some(&"status") {
                eprintln!(
                    "Status unavailable · {e}\nRun umbra status in a Git checkout with a commit. Use umbra doctor --setup anywhere to check installation."
                );
            } else {
                let mut failure = json!({"unavailable":e.to_string()});
                if let Some(policy) = e.downcast_ref::<predict::PolicyFailure>() {
                    failure["committed"] = policy.state.clone();
                }
                println!("{failure}");
            }
            return Ok(2);
        }
        None => {
            eprintln!("Invalid arguments. Run umbra --help.");
            return Ok(2);
        }
    };
    if request == ["predict", "--replay"]
        && reply["mode"] == "shadow"
        && store == home.join(".local/share/umbra")
    {
        reply["hook_coverage"] = crate::hooks::coverage(&home);
    }
    if reply.is_object() || reply.is_array() {
        if !compact && request.first() == Some(&"status") {
            status::print_status(&reply);
        } else if !compact && request.first() == Some(&"map") {
            println!(
                "Project map · {} eligible files · {} tracked entries",
                reply["eligible"], reply["tracked_entries"]
            );
            for path in reply["paths"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
            {
                println!("  {path}");
            }
            if reply["eligible"] == 0 {
                println!("No matching tracked files. Check git ls-files and any --path filter.");
            } else if reply["truncated"] == true {
                println!("Sample only · narrow with umbra map --path <folder>");
            }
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
