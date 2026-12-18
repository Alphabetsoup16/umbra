//! Group edits by checkout before reserving paths. Never infer a write from a read.
use crate::{Result, store::*};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

pub fn decision(ag: bool, reason: Option<&str>) -> Value {
    match (ag, reason) {
        (true, Some(r)) => json!({"decision":"deny","reason":r}),
        (true, None) => json!({"decision":"allow"}),
        (_, Some(r)) => {
            json!({"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":r}})
        }
        _ => json!({}),
    }
}
pub fn pre(home: &Path, host: &str, v: &Value) -> Result<Value> {
    let ag = host == "antigravity";
    let session = v[if ag { "conversationId" } else { "session_id" }]
        .as_str()
        .unwrap_or("");
    if std::env::var("UMBRA_COORD").as_deref() == Ok("off")
        || host == "claude"
            && v["hook_event_name"]
                .as_str()
                .is_some_and(|e| e != "PreToolUse")
    {
        return Ok(decision(ag, None));
    }
    let cwd = v["cwd"]
        .as_str()
        .or_else(|| v["workspacePaths"][0].as_str())
        .map(std::path::PathBuf::from)
        .unwrap_or(std::env::current_dir()?);
    let names = edited(host, v)?;
    if names.is_empty() {
        return Ok(decision(ag, None));
    }
    let mut groups = BTreeMap::<String, BTreeSet<String>>::new();
    for name in names {
        let file = cwd.join(name);
        let parent = file
            .ancestors()
            .skip(1)
            .find(|p| p.exists())
            .ok_or("parent")?;
        let Ok(root) = git(parent, &["rev-parse", "--show-toplevel"]) else {
            continue;
        };
        groups
            .entry(root)
            .or_default()
            .insert(file.to_str().ok_or("name")?.to_owned());
    }
    if groups.is_empty() {
        return Ok(decision(ag, None));
    }
    let owner = digest(&[host, session])?;
    let mut db = open(home, "live", uid())?;
    let mut plans = Vec::new();
    for (root, files) in groups {
        let s = Scope::at(Path::new(&root))?;
        if mode(&db, &s.project)? != "managed" {
            continue;
        }
        let keys = files
            .iter()
            .map(|p| crate::writer::key(&s.root, &cwd, p))
            .collect::<Result<BTreeSet<_>>>()?;
        let clean = git(&s.root, &["status", "--porcelain", "--untracked-files=all"])?.is_empty();
        plans.push((s, keys, clean));
    }
    if plans.is_empty() {
        return Ok(decision(ag, None));
    }
    if matches!(session.trim(), "" | "unknown-session") {
        return Ok(decision(ag, Some("Missing session for a managed edit.")));
    }
    // Git work stays outside the write lock. A denial rolls back every reservation.
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let mut overlaps = false;
    for (s, keys, clean) in plans {
        let (reason, overlap) = crate::writer::reserve(&tx, &s, host, &owner, &keys, clean)?;
        if reason.is_some() {
            return Ok(decision(ag, reason));
        }
        overlaps |= overlap > 0;
    }
    tx.commit()?;
    if overlaps {
        eprintln!("Umbra overlap in a separate checkout.");
    }
    Ok(decision(ag, None))
}

pub(crate) fn observation_kind(name: &str) -> Option<&'static str> {
    match name {
        "view_file" | "read_file" | "Read" | "view_code_item" | "view_file_outline"
        | "list_dir" | "list_directory" | "list_files" => Some("inspect"),
        "grep_search" | "find_by_name" | "search_file" | "search_files" | "search_text"
        | "find_files" | "Grep" | "Glob" => Some("search"),
        "shell" | "shell_command" | "exec_command" | "Bash" | "run_command" => Some("shell"),
        _ => None,
    }
}

pub fn edited<'a>(host: &str, v: &'a Value) -> Result<BTreeSet<&'a str>> {
    let ag = host == "antigravity";
    let args = if ag {
        &v["toolCall"]["args"]
    } else {
        &v["tool_input"]
    };
    let tool = if ag {
        &v["toolCall"]["name"]
    } else {
        &v["tool_name"]
    };
    let tool = tool.as_str().unwrap_or_default();
    if ag && observation_kind(tool).is_some() {
        return Ok(BTreeSet::new());
    }
    if ag
        && ["run_command", "view_", "grep_search", "find_by_name"]
            .iter()
            .any(|prefix| tool.starts_with(prefix))
    {
        return Ok(BTreeSet::new());
    }
    let mut names = BTreeSet::new();
    if host == "claude" {
        let key = match tool {
            "NotebookEdit" => "notebook_path",
            "Write" | "Edit" => "file_path",
            _ => return Ok(BTreeSet::new()),
        };
        names.insert(args[key].as_str().ok_or("path")?);
    } else {
        for key in [
            "Path",
            "TargetFile",
            "AbsolutePath",
            "file_path",
            "path",
            "target_file",
        ] {
            if let Some(path) = args[key].as_str().filter(|s| !s.trim().is_empty()) {
                names.insert(path.trim());
            }
        }
        let command = (host == "codex" && tool == "apply_patch").then_some(&args["command"]);
        for patch in [args, &args["patch"], &args["raw"], &args["input"]]
            .into_iter()
            .chain(command)
            .filter_map(Value::as_str)
        {
            // Unknown patch syntax must not silently drop a path from a claim.

            for line in patch.lines().filter(|s| s.starts_with("***")) {
                let line = line.trim_end();
                if let Some(name) = [
                    "*** Add File: ",
                    "*** Update File: ",
                    "*** Delete File: ",
                    "*** Move to: ",
                ]
                .iter()
                .find_map(|p| line.strip_prefix(p))
                {
                    names.insert(name.trim());
                } else if !matches!(
                    line,
                    "*** Begin Patch" | "*** End Patch" | "*** End of File"
                ) {
                    return Err("patch syntax".into());
                }
            }
        }
    }
    Ok(names)
}

// Compare only the installed Umbra entries. Never run commands or return
// configuration text. A matching entry says nothing about client trust.
pub fn coverage(user: &Path) -> Value {
    let mut out = json!({});
    for (host, path, key, template) in [
        (
            "codex",
            ".codex/hooks.json",
            "hooks",
            include_str!("../integrations/codex/hooks.json"),
        ),
        (
            "antigravity",
            ".gemini/config/plugins/umbra/hooks.json",
            "umbra",
            include_str!("../integrations/antigravity/hooks.json"),
        ),
    ] {
        let file = user.join(path);
        let Ok(metadata) = file.symlink_metadata() else {
            out[host] = json!("unavailable");
            continue;
        };
        let Some(config) = metadata
            .is_file()
            .then(|| std::fs::File::open(file).ok())
            .flatten()
            .and_then(|f| crate::read_bounded(f, 128 * 1024).ok())
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            out[host] = json!("unreadable");
            continue;
        };
        let expected: Value = serde_json::from_str(template).expect("embedded hooks");
        for event in [
            "UserPromptSubmit",
            "SessionStart",
            "PreInvocation",
            "PostToolUse",
            "Stop",
        ] {
            let group = &expected[key][event][0];
            if group.is_null() {
                continue;
            }
            let command = format!("{}/.local/bin/umbra hook {host} {event}", user.display());
            let installed = config[key][event].as_array().and_then(|rows| {
                rows.iter().find(|row| {
                    let matches =
                        |h: &Value| h["command"].as_str().is_some_and(|cmd| cmd == command);
                    matches(row)
                        || row["hooks"]
                            .as_array()
                            .is_some_and(|hooks| hooks.iter().any(matches))
                })
            });
            if event == "PostToolUse"
                && let Some(actual) = installed.and_then(|row| row["matcher"].as_str())
                && actual
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'|'))
            {
                let expected = group["matcher"].as_str().unwrap_or_default();
                let mut missing = 0;
                for name in expected
                    .split('|')
                    .filter(|name| observation_kind(name).is_some())
                {
                    if !actual.split('|').any(|v| v == name) {
                        missing += 1;
                    }
                }
                out[host]["unmatched_observation_tools"] = json!(missing);
            }
            out[host][event] = json!(match installed {
                None => "missing",
                Some(row) if row["matcher"] == group["matcher"] => "configured",
                Some(_) => "custom_or_stale",
            });
        }
    }
    out
}
