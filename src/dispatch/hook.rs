//! Bound and validate the client envelope before dispatching a turn.
use super::*;
use std::path::Path;

pub(super) fn handle(
    home: &Path,
    store: &Path,
    host: &str,
    event: &str,
    policy: &str,
) -> io::Result<i32> {
    let prefix = read_bounded(io::stdin(), 8 * LIMIT);
    let ag = host == "antigravity";
    let disabled = env::var("UMBRA_COORD").as_deref() == Ok("off");
    let Some(payload) = prefix
        .ok()
        .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
        .filter(Value::is_object)
    else {
        if event == "PreToolUse" {
            println!(
                "{}",
                hooks::decision(ag, Some("Cannot verify malformed tool input."))
            );
        }
        return Ok(0);
    };
    if event == "PreToolUse" {
        let reply = hooks::pre(store, home, policy, host, &payload).unwrap_or_else(|_| {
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
    if host == "claude"
        && (session == "unknown-session"
            || !payload["cwd"].is_string()
            || payload["agent_id"].is_string()
            || payload["hook_event_name"]
                .as_str()
                .is_some_and(|s| s != event))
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
        home: store,
        host,
        session,
        event,
        payload: &payload,
        cwd,
        user: home,
        policy,
        disabled,
    };
    let reply = turn.run().unwrap_or_else(|_| {
        eprintln!("Umbra hook could not record this event.");
        if ag && event == "Stop" {
            serde_json::json!({"decision":"stop"})
        } else {
            serde_json::json!({})
        }
    });
    writeln!(io::stdout(), "{reply}")?;
    Ok(0)
}
