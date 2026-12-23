//! Use a single SQLite snapshot. Delegate resource-specific trust checks to their verifier.
use crate::{Result, store::*};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::path::Path;
fn stale(seen: f64, at: f64) -> bool {
    !(0.0..900.).contains(&(at - seen))
}
pub fn read(home: &Path, doctor: bool, opts: &[&str]) -> Result<Value> {
    let mut args = opts.iter().copied();
    let (mut host, mut session) = ("human", "");
    while let Some(k) = args.next() {
        match k {
            "--host" => host = args.next().ok_or("host")?,
            "--session" => session = args.next().ok_or("session")?,
            _ => return Err(format!("unexpected flag {k:?}").into()),
        }
    }
    if !matches!(
        host,
        "codex" | "claude" | "hermes" | "antigravity" | "human"
    ) {
        return Err("unknown host".into());
    }

    let scope = Scope::at(Path::new("."))?;
    let mut db = open(home, "live", uid())?;
    let tx = db.transaction()?;
    let mut result = report(
        home,
        &tx,
        &scope,
        if doctor { "doctor" } else { "status" },
        host,
        &digest(&[host, session])?,
        None,
    )?;
    result["scope"] =
        json!({"mode":"project","predict":"project","lessons":"checkout","checkpoints":"project"});
    Ok(result)
}
pub fn report(
    home: &Path,
    tx: &rusqlite::Transaction,
    scope: &Scope,
    cmd: &str,
    host: &str,
    owner: &str,
    current: Option<&Value>,
) -> Result<Value> {
    let doctor = cmd == "doctor";
    let project = &scope.project;
    let tree = &scope.tree;
    let at = now()?;
    let mode = mode(tx, project)?;
    let (profiles, approved) = crate::grants::profiles(tx, scope)?;
    let mut checkpoint = Value::Null;
    let mut stale_claims = vec![];
    let mut generation = None;

    {
        let mut stmt = tx.prepare("SELECT gen,seen,tree,owner FROM leases WHERE project=?")?;
        let mut rows = stmt.query([project])?;
        while let Some(row) = rows.next()? {
            let number: i64 = row.get(0)?;
            if stale(row.get(1)?, at) {
                stale_claims.push(number);
            }
            if row.get::<_, String>(2)? == *tree && row.get::<_, String>(3)? == owner {
                generation = Some(number);
            }
        }
    }

    let mut activity = Vec::new();
    let mut guide = format!("{} Mode {mode}. ", crate::cli::GUIDE);
    if mode == "managed" {
        guide.push_str("Use umbra status. Pause for another writer. ");
        if host == "hermes" {
            guide.push_str(
                "Read only. Respect writers. Use existing verification and approval tools. ",
            )
        } else if approved.len() != profiles.as_object().ok_or("profiles")?.len() {
            guide.push_str(
                "Some test approvals are stale. Inspect status and run only current profiles. ",
            )
        } else if !approved.is_empty() {
            guide.push_str(&format!(
                "For relevant tests use umbra check ({}). ",
                approved.join(", ")
            ))
        }
    }
    {
        let mut stmt=tx.prepare("SELECT s.host,s.tree,s.state,s.seen,s.base,l.gen IS NOT NULL
          FROM sessions s LEFT JOIN leases l ON l.project=s.project AND l.tree=s.tree AND l.owner=s.owner
          WHERE s.project=? AND (s.seen>? OR l.gen IS NOT NULL)
          ORDER BY (l.gen IS NOT NULL) DESC,(s.tree=?) DESC,s.seen DESC LIMIT ?")?;
        let mut rows = stmt.query(params![project, at - 86400., tree, SESSION_LIMIT as i64])?;
        while let Some(row) = rows.next()? {
            let host: String = row.get(0)?;
            let checkout: String = row.get(1)?;
            let seen: f64 = row.get(3)?;
            let state = if stale(seen, at) {
                "stale".to_owned()
            } else {
                row.get(2)?
            };
            let writer: bool = row.get(5)?;
            let here = checkout == *tree;
            if activity.len() < 5 {
                if !activity.is_empty() {
                    guide.push(' ');
                }
                guide.push_str(&format!(
                    "{host} {state} {} ({}).",
                    if writer { "writer" } else { "reader" },
                    if here { "here" } else { "other checkout" }
                ));
            }
            activity.push(json!({"host":host,"checkout":checkout.chars().take(10).collect::<String>(),"here":here,
                "state":state,"seen":seen,"base":row.get::<_,String>(4)?.chars().take(12).collect::<String>(),"writer":writer}));
        }
    }
    if let Some(number) = generation {
        guide.push_str(&format!(" Current lease {number}."));
    }
    let mut jobs = Vec::new();
    {
        let mut stmt=tx.prepare("SELECT id,profile,host,base,started,seen,state,code,tests,skipped FROM jobs WHERE project=? AND seen BETWEEN ? AND ? ORDER BY id DESC LIMIT 5")?;
        let mut rows = stmt.query(params![project, at - 86400., at])?;
        while let Some(row) = rows.next()? {
            let seen: f64 = row.get(5)?;
            let mut state: String = row.get(6)?;
            if state == "running" && at - seen > 10. {
                state = "stale".to_owned();
            }
            if jobs.is_empty() && mode != "off" {
                guide.push_str(&format!(" Last project check {state} (observe only)."));
                if state == "failed" {
                    let id: i64 = row.get(0)?;
                    let failure=tx.query_row("SELECT locations FROM failures JOIN jobs ON job=id WHERE project=? AND tree=? AND branch=? AND base=? AND id=? AND seen BETWEEN ? AND ?",params![project,tree,scope.branch,scope.head,id,at-86400.,at],|r|r.get::<_,String>(0)).optional()?;
                    if let Some(details) = failure {
                        guide.push_str(&format!(
                            " Historical failure #{id} {} {details}. Recheck current files.",
                            row.get::<_, String>(1)?
                        ))
                    }
                }
            }
            jobs.push(json!({"id":row.get::<_,i64>(0)?,"profile":row.get::<_,String>(1)?,"host":row.get::<_,String>(2)?,
              "base":row.get::<_,String>(3)?,"started":row.get::<_,f64>(4)?,"seen":seen,"state":state,
              "code":row.get::<_,Option<i64>>(7)?,"tests":row.get::<_,Option<i64>>(8)?,"skipped":row.get::<_,Option<i64>>(9)?}));
        }
    }
    if mode != "off" {
        let tool = if host == "hermes" {
            "umbra_search"
        } else {
            "umbra search"
        };
        guide.push_str(&format!(
            " Use {tool} for ranked code, similar implementations and failed checks."
        ));
        if let Some(locations) = current {
            guide.push_str(&format!(
                " Candidate locations (partial, local data only) {}.",
                crate::encoding::canonical(locations)
            ));
        }
        if cmd == "status"
            && let Some(prior) = prior(tx, scope, at)?
        {
            let next = prior["next"].as_str().ok_or("next")?;
            guide.push_str(&format!(
                " Prior task host={} goal={} (unverified). {}{}.",
                prior["host"].as_str().ok_or("host")?,
                prior["goal"].as_str().ok_or("goal")?,
                next[..1].to_uppercase(),
                &next[1..]
            ));
            for (key, label) in [
                ("files", "Local file hints only"),
                ("candidates", "Prior candidate locations (unverified)"),
            ] {
                if (key != "candidates" || current.is_none())
                    && prior[key].as_array().is_some_and(|v| !v.is_empty())
                {
                    guide.push_str(&format!(
                        " {label} {}.",
                        crate::encoding::canonical(&prior[key])
                    ));
                    break;
                }
            }
            checkpoint = prior;
        }
    }
    let mut result = json!({"checkpoint":checkpoint,"mode":mode,"activity":activity,"jobs":jobs,"overlap":0,"guidance":guide,
       "generation":generation,"blocked":null,"stale_claims":stale_claims,"profile_trusted":!approved.is_empty(),"profiles":profiles});
    if doctor {
        result["schema"] = json!(2);
        result["database_bytes"] = json!(home.join("live/state.sqlite").metadata()?.len());
        result["hooks"] =
            json!("Verify actual delivery per client. Shell edits bypass file hooks.");
    }
    Ok(result)
}

fn prior(tx: &rusqlite::Transaction, s: &Scope, at: f64) -> Result<Option<Value>> {
    let sql = "SELECT host,kind,files,seen FROM tasks WHERE project=? AND tree=? AND branch=? AND base=? AND seen BETWEEN ? AND ? ORDER BY seen DESC LIMIT 1";
    let Some((host, goal, files, seen)) = tx
        .query_row(
            sql,
            params![s.project, s.tree, s.branch, s.head, at - 86400., at],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, f64>(3)?,
                ))
            },
        )
        .optional()?
    else {
        return Ok(None);
    };
    let refs: Value = serde_json::from_str(&files)?;
    let (files, candidates) = if refs.is_array() {
        (refs, json!([]))
    } else {
        (refs["files"].clone(), refs["candidates"].clone())
    };
    let next = if files.as_array().is_some_and(|v| !v.is_empty()) {
        "review working diff and verify"
    } else {
        "recheck current source"
    };
    Ok(Some(
        json!({"host":host,"goal":goal,"files":files,"candidates":candidates,"seen":seen,"next":next}),
    ))
}
fn print_clients(help: &Value) {
    if help["recent"].as_object().is_some_and(|v| !v.is_empty()) {
        println!("Client activity · up to 128 recent events over 7 days");
    }
    for (client, signals) in help["recent"].as_object().into_iter().flatten() {
        let observed = if signals["matched_requests"].is_number() {
            "request followed by a tool in the same session"
        } else if signals["request"] == true && signals["tool"] == true {
            "requests and tools seen · no confirmed pair in this sample"
        } else if signals["request"] != true && signals["linked"].is_number() {
            "request linked after a tool · start in this checkout for direct attribution"
        } else if signals["request"] != true && signals["boundaries"].is_number() {
            "turn boundary only · start in this checkout for direct attribution"
        } else if signals["sample_full"] == true && signals["request"] != true {
            "tools seen · no request in this sample"
        } else if signals["sample_full"] == true && signals["tool"] != true {
            "request seen · no tool in this sample"
        } else {
            crate::predict::reports::delivery_label(
                client,
                signals["request"] == true,
                signals["tool"] == true,
            )
        };
        println!(
            "  {client} · {observed} · requests {} · tool events {}",
            signals["requests"].as_u64().unwrap_or(0),
            signals["tools"].as_u64().unwrap_or(0)
        );
        if signals["tools"].as_u64().unwrap_or(0) > 0 && signals["request"] != true {
            println!("    No direct prompt here · linked tools cannot trigger source delivery");
        }
        if client == "hermes" {
            println!("    Pattern hints unavailable · only attributed Umbra tools count");
        }
    }
    if help["state"] != "learning" && help["state"] != "assisting" {
        return;
    }
    let mut minimum = None;
    for (host, goals) in help["by_host"].as_object().into_iter().flatten() {
        let Some((goal, g)) = goals.as_object().and_then(|m| {
            m.iter()
                .max_by_key(|(_, g)| (g["state"] == "qualified", g["scored"].as_u64()))
        }) else {
            continue;
        };
        let reason = match g["state"].as_str() {
            Some("qualified") => "eligible for hints",
            Some("coverage") => "too few observed outcomes",
            Some("baseline") => "simple guesses still competitive",
            Some("cooling") => "recent results inconsistent",
            Some("unsupported") => "no hint for this action",
            _ => "gathering evidence",
        };
        println!(
            "  {host} · {goal} · {} comparable outcomes from {} requests · {} active days · {reason}",
            g["scored"], g["requests"], g["active_days"]
        );
        if g["state"] == "learning" {
            minimum = Some(g);
        }
    }
    if let Some(g) = minimum {
        println!(
            "  Per pattern · {} comparisons across {} days in the last week, then quality checks\n  The first result sets a baseline. Simultaneous, overlapping and excess results (over 16 per day) do not count.",
            g["required"], g["required_days"]
        );
    }
}

const SESSION_LIMIT: usize = 32;

pub fn print_status(reply: &Value) {
    let field = |v: &Value| v.as_str().unwrap_or_default().to_string();
    let sessions = reply["activity"].as_array().map_or(0, Vec::len);
    println!(
        "Umbra {} · recent sessions {sessions}{}",
        field(&reply["mode"]),
        if sessions == SESSION_LIMIT {
            " (display limit)"
        } else {
            ""
        }
    );
    println!(
        "Linked worktrees share mode, predictions and checkpoints. Lessons belong to this checkout."
    );
    let help = &reply["assistance"];
    if let Some(state) = help["state"].as_str() {
        let detail = match state {
            "new" => " · no prediction store yet".to_owned(),
            "excluded" => " · this checkout is outside collection".to_owned(),
            "unavailable" => " · check umbra doctor and retry".to_owned(),
            "off" => " · collection paused or project coordination off".to_owned(),
            "shadow" => " · learning silently · umbra predict --auto enables qualified hints across managed projects".to_owned(),
            "advisory" => " · hints require managed mode (umbra mode managed also enables claim checks and clears test trust on mode change)".to_owned(),
            "assisting" => format!(" · {} qualified patterns", help["qualified"]),
            "learning" => " · waiting for reliable patterns".to_owned(),
            _ => String::new(),
        };
        println!("Predict {state}{detail}");
    }
    print_clients(help);
    if reply["activity"].as_array().is_some_and(Vec::is_empty)
        && help["recent"].as_object().is_none_or(|r| r.is_empty())
    {
        println!("Explore now · umbra map --limit 5 · umbra symbol <name>");
        if !matches!(
            help["state"].as_str(),
            Some("off" | "excluded" | "unavailable")
        ) {
            println!(
                "No recent client activity · run umbra doctor --setup and start a fresh thread here"
            );
        }
    }
    if help["source_context"] == true {
        println!("Source context on · managed project · umbra predict --context-off to disable");
    }
    for (name, p) in reply["profiles"].as_object().into_iter().flatten() {
        let current = if p["current"] == true {
            "approved"
        } else {
            "stale"
        };
        let basis = if p["include"].as_array().is_some_and(|v| !v.is_empty()) {
            "inputs"
        } else {
            "revision"
        };
        print!("{name} {current} {basis}");
        for target in p["targets"].as_array().into_iter().flatten().take(6) {
            print!(" {}", field(target))
        }
        println!();
        if let Some(image) = p["postgres"].as_str() {
            println!("  disposable PostgreSQL {image}")
        }
        for pkg in p["npm"].as_array().into_iter().flatten() {
            println!("  offline {} {}", field(&pkg[0]), field(&pkg[1]))
        }
    }
    if !reply["checkpoint"].is_null() {
        println!(
            "Prior task · {} · {} · {}",
            field(&reply["checkpoint"]["host"]),
            field(&reply["checkpoint"]["goal"]),
            field(&reply["checkpoint"]["next"])
        )
    }
    let mut idle = std::collections::BTreeMap::new();
    for row in reply["activity"].as_array().into_iter().flatten() {
        if row["writer"] != true && row["state"] == "idle" {
            *idle
                .entry((
                    field(&row["host"]),
                    if row["here"] == true {
                        "here".to_owned()
                    } else {
                        field(&row["checkout"])
                    },
                ))
                .or_insert(0usize) += 1;
            continue;
        }
        println!(
            "{} {} {} {} {}",
            field(&row["host"]),
            field(&row["state"]),
            if row["writer"] == true {
                "writer"
            } else {
                "reader"
            },
            if row["here"] == true {
                "here".into()
            } else {
                field(&row["checkout"])
            },
            field(&row["base"])
        );
    }
    for ((host, checkout), count) in idle {
        println!("{host} · {checkout} · idle sessions {count}");
    }
    let num = |n: &Value| {
        if n.is_null() {
            "None".into()
        } else {
            n.to_string()
        }
    };
    for job in reply["jobs"].as_array().into_iter().flatten() {
        println!(
            "check {} {} {} tests {} skipped {}",
            job["id"],
            field(&job["host"]),
            field(&job["state"]),
            num(&job["tests"]),
            num(&job["skipped"])
        );
    }
    if let Some(stale) = reply["stale_claims"].as_array().filter(|v| !v.is_empty()) {
        println!(
            "Stale leases {}",
            stale
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join(" ")
        )
    }
    if let Some(n) = reply["generation"].as_u64() {
        println!("Your generation {n}")
    }
}
