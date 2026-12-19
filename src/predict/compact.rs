//! Ephemeral, goal-conditioned view over the current stream. Never a training input.
use serde_json::{Value, json};

const BUDGET: usize = 384;

fn labels<'a>(field: &'a Value, allowed: &[&str]) -> Option<Vec<&'a str>> {
    let mut out = Vec::new();
    for item in field.as_array()? {
        let label = item.as_str()?;
        if !allowed.contains(&label) {
            return None;
        }
        if !out.contains(&label) {
            out.push(label);
        }
    }
    Some(out)
}

pub(crate) fn focus(goal: &str) -> Option<&'static str> {
    Some(match goal {
        "debug" | "verify" | "implement" => "edit",
        "review" => "inspect",
        "locate" | "compare" => "search",
        _ => return None,
    })
}

// Select the most relevant observation plus the latest distinct one, in time order.
// A later edit invalidates a check. A newer result always supersedes an older one.
pub(super) fn extract(data: &Value, preview: &Value, now: i64) -> Option<Value> {
    if data["closed"] != false {
        return None;
    }
    let goal = data["goal"].as_str()?;
    let focus = focus(goal)?;
    let trail = data["trail"].as_array()?;
    if !(2..=8).contains(&trail.len()) {
        return None;
    }
    let mut previous = now;
    let mut latest = None;
    let mut important = None;
    let mut check = None;
    let mut count = 0;
    for event in trail.iter().rev() {
        let fields = event.as_array()?;
        let [time, intent, signal] = fields.as_slice() else {
            return None;
        };
        let time = time.as_i64()?;
        if time > previous {
            return None;
        }
        if time < now - 300 || intent != goal {
            break;
        }
        previous = time;
        count += 1;
        let signal = signal.as_str()?;
        match signal {
            "passed" | "failed" | "inconclusive" if check.is_none() => {
                check = Some(if data["observed_check"] == signal {
                    signal
                } else {
                    "inconclusive"
                });
            }
            "edit" | "search" | "inspect" | "attempt" => {
                if signal == "edit" {
                    check.get_or_insert("unknown");
                }
                latest.get_or_insert(signal);
                if signal == focus {
                    important.get_or_insert(signal);
                }
            }
            _ => {}
        }
    }
    if count < 2 || (latest.is_none() && check.is_none()) {
        return None;
    }
    let mut recent = Vec::new();
    if important != latest
        && let Some(signal) = important
    {
        recent.push(signal);
    }
    if let Some(signal) = latest {
        recent.push(signal);
    }
    let omit = labels(&data["omit"], &["edit", "verify", "check"])?;
    let mut open = labels(&data["gaps"], &["check", "review"])?;
    open.retain(|label| !omit.contains(label));
    let mut view = json!({
        "goal":goal, "excluded":omit, "outstanding":open,
        "activity":recent, "last_observed_check":check.unwrap_or("unknown"),
        "source":"stream", "authority":"observation only"
    });
    // Reuse only paths already validated by prepared(). Never read or embed source text.
    let range = &preview["prepared_range"];
    let prepared = preview["prepared"].as_array()?;
    if let Some(path) = range["path"]
        .as_str()
        .filter(|_| prepared.contains(&range["path"]))
        .or_else(|| prepared.first()?.as_str())
    {
        view["reopen"] = json!(path);
        if view.to_string().len() <= BUDGET {
            return Some(view);
        }
        view.as_object_mut()?.remove("reopen");
    }
    (view.to_string().len() <= BUDGET).then_some(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(goal: &str, events: &[&str]) -> Value {
        let trail: Vec<_> = events
            .iter()
            .enumerate()
            .map(|(i, e)| json!([500 + i, goal, e]))
            .collect();
        json!({"goal":goal,"trail":trail,"closed":false,"omit":[],"gaps":["check","review"],"observed_check":"failed"})
    }
    fn view(data: &Value) -> Value {
        extract(data, &json!({"prepared":[]}), 510).unwrap()
    }
    #[test]
    fn task_changes_which_observation_survives() {
        for (goal, focus) in [
            ("review", "inspect"),
            ("debug", "edit"),
            ("locate", "search"),
        ] {
            let data = stream(
                goal,
                &["edit", "inspect", "search", "attempt", "attempt", "attempt"],
            );
            assert_eq!(view(&data)["activity"], json!([focus, "attempt"]));
        }
    }
    #[test]
    fn latest_result_with_edit_fence() {
        let mut data = stream("verify", &["edit", "passed", "failed", "inspect"]);
        assert_eq!(view(&data)["last_observed_check"], "failed");
        data["observed_check"] = json!("passed");
        assert_eq!(view(&data)["last_observed_check"], "inconclusive");
        data["trail"]
            .as_array_mut()
            .unwrap()
            .push(json!([508, "verify", "edit"]));
        assert_eq!(view(&data)["last_observed_check"], "unknown");
        data["omit"] = json!(["verify", "check"]);
        assert_eq!(view(&data)["outstanding"], json!(["review"]));
    }
    #[test]
    fn reject_stale_mixed_or_malformed_inputs() {
        let empty = json!({"prepared":[]});
        let data = stream("review", &["search", "inspect"]);
        for (key, value) in [
            ("closed", json!(true)),
            ("goal", json!("secret")),
            ("omit", json!(["secret"])),
            (
                "trail",
                json!([[501, "review", "edit"], [500, "review", "inspect"]]),
            ),
            (
                "trail",
                json!([[500, "debug", "edit"], [501, "review", "inspect"]]),
            ),
        ] {
            let mut changed = data.clone();
            changed[key] = value;
            assert!(extract(&changed, &empty, 510).is_none());
        }
        for at in [499, 801, 900] {
            assert!(extract(&data, &empty, at).is_none());
        }
    }
    #[test]
    fn reference_requires_validation_and_space() {
        let mut data = stream("verify", &["search", "inspect"]);
        data["preferences"] = json!(["secret"]);
        data["omit"] = json!(["check", "verify", "edit"]);
        let mut preview = json!({"prepared":["a.rs","b.rs"],"prepared_range":{"path":"b.rs"}});
        assert_eq!(extract(&data, &preview, 510).unwrap()["reopen"], "b.rs");
        preview["prepared"] = json!(["a.rs"]);
        assert_eq!(extract(&data, &preview, 510).unwrap()["reopen"], "a.rs");
        preview["prepared"] = json!(["x".repeat(512)]);
        let report = extract(&data, &preview, 510).unwrap();
        assert!(report.get("reopen").is_none());
        assert!(report.to_string().len() <= BUDGET);
        assert!(!report.to_string().contains("secret"));
    }
}
