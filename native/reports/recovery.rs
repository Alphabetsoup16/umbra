//! Replay after failed checks. Missing targets remain ungraded.
use super::research::{CASES, SESSIONS};
use super::*;
struct Case<'a> {
    start: i64,
    end: i64,
    sid: &'a str,
    mask: i64,
    label: Option<(i64, i64)>,
}
fn pick(order: &[i64], mask: i64) -> Option<i64> {
    order.iter().copied().find(|x| x & mask != 0)
}
fn score(rows: &[&Case], order: &[i64]) -> V {
    let mut counts = json!({"cases":rows.len()});
    for row in rows {
        match (pick(order, row.mask), row.label) {
            (None, _) => inc(&mut counts, "silent"),
            (_, None) => inc(&mut counts, "ungraded"),
            (Some(bit), Some((mask, _))) if bit & mask == 0 => inc(&mut counts, "wrong"),
            (_, Some((_, age))) if age < 5 => inc(&mut counts, "late"),
            (_, Some((_, age))) => {
                inc(&mut counts, "matched");
                add(&mut counts, "lead_seconds", age)
            }
        }
    }
    counts["net"] = json!(n(&counts["matched"]) - 2 * n(&counts["wrong"]));
    counts
}
fn compare(rows: &[Case], starts: &Map<&str, i64>) -> V {
    let split = rows[(rows.len() - 1) * 7 / 10].start;
    let dev = rows.iter().filter(|r| r.end <= split).collect::<Vec<_>>();
    let test = rows
        .iter()
        .filter(|r| starts[r.sid] > split)
        .collect::<Vec<_>>();
    let mut out =
        json!({"status":"insufficient","excluded_overlap":rows.len()-dev.len()-test.len()});
    let mut ready = true;
    for (key, part) in [("development", &dev), ("holdout", &test)] {
        let labelled = part
            .iter()
            .filter(|r| r.label.is_some())
            .map(|r| r.sid)
            .collect::<Vec<_>>();
        let sessions = labelled.iter().collect::<Set<_>>().len();
        ready &= labelled.len() >= CASES && sessions >= SESSIONS;
        out[key] = json!({"cases":part.len(),"graded":labelled.len(),"sessions":sessions});
    }
    if !ready {
        return out;
    }
    let mut known = Map::new();
    let mut best = (i64::MAX, usize::MAX, i64::MAX);
    let mut winner = ("silent", &[] as &[i64]);
    out["development"]["equivalent"] = json!({});
    let policies: [(&str, &[i64]); 5] = [
        ("silent", &[]),
        ("receipt", &[1]),
        ("prepared", &[2]),
        ("receipt_first", &[1, 2]),
        ("prepared_first", &[2, 1]),
    ];
    let masks = dev.iter().map(|c| c.mask).collect::<Set<_>>();
    for (key, order) in policies {
        let signature = masks.iter().map(|&m| pick(order, m)).collect::<Vec<_>>();
        if let Some(other) = known.get(&signature) {
            out["development"]["equivalent"][key] = json!(other);
            continue;
        }
        known.insert(signature, key);
        let result = score(&dev, order);
        let rank = (-n(&result["net"]), order.len(), n(&result["wrong"]));
        if rank < best {
            best = rank;
            winner = (key, order)
        }
        out["development"]["policies"][key] = result;
    }
    for (key, order) in [policies[0], policies[1], winner] {
        out["holdout"]["policies"][key] = score(&test, order)
    }
    let final_scores = &out["holdout"]["policies"];
    let delta = n(&final_scores[winner.0]["net"]) - n(&final_scores["receipt"]["net"]).max(0);
    out["status"] = json!("compared");
    out["selected"] = json!(winner.0);
    out["delta"] = json!(delta);
    out["comparison"] = json!(if delta < 0 {
        "regressed"
    } else if delta == 0 {
        "no_gain"
    } else {
        "positive_proxy"
    });
    out
}
pub(super) fn summary(seq: &Series) -> V {
    let mut starts = Map::new();
    let mut groups: Map<&str, Vec<Case>> = Map::new();
    let mut totals = json!({});
    let mut paths = json!({});
    for (i, &e) in seq.events.iter().enumerate() {
        let at = n(&e["at"]);
        let sid = s(&e["session"]);
        if i > 0 && at < n(&seq.events[i - 1]["at"]) {
            return json!({"status":"clock_reversal","sent":0,"automatic_promotion":false});
        }
        starts.entry(sid).or_insert(at);
        if e["action"] != "check" {
            continue;
        }
        if !profile(&e["profile"]) || !matches!(s(&e["outcome"]), "passed" | "failed") {
            inc(&mut totals, "inconclusive");
            continue;
        }
        if e["outcome"] != "failed" {
            continue;
        }
        inc(&mut totals, "verification_failures");
        let options = &e["experiment"];
        if options.get("options").is_none() || sid.is_empty() {
            inc(&mut totals, "unrecorded");
            continue;
        }
        let mut first = "unobserved";
        let mut result = "unknown";
        let mut label = None;
        let mut end = at;
        for (distance, other) in seq.next(i, 8).enumerate() {
            let age = n(&other["at"]) - at;
            if !(0..=300).contains(&age)
                || matches!(s(&other["origin"]), "request" | "lifecycle")
                || other["resumed"] == true
            {
                break;
            }
            end = at + age;
            if distance == 0 {
                first = s(&other["action"])
            }
            let read = &other["experiment"]["read"];
            if read[0] == distance + 1 && read[1] == age {
                label = Some((n(&read[2]), age))
            }
            if other["action"] == "check" {
                if other["profile"] == e["profile"]
                    && matches!(s(&other["outcome"]), "passed" | "failed")
                {
                    result = s(&other["outcome"])
                }
                break;
            }
        }
        inc(&mut paths[first], result);
        let mask = n(&options["options"]);
        if mask == 0 {
            inc(&mut totals, "no_target");
            continue;
        }
        add(&mut totals, "receipt_available", mask & 1);
        add(&mut totals, "prepared_available", (mask & 2) >> 1);
        add(&mut totals, "same_file", n(&options["same_file"]));
        add(
            &mut totals,
            "indexed_bytes_referenced",
            n(&options["bytes"]),
        );
        inc(
            &mut totals,
            if label.is_some() {
                "graded"
            } else {
                "ungraded"
            },
        );
        groups.entry(s(&e["profile"])).or_default().push(Case {
            start: at,
            end,
            sid,
            mask,
            label,
        });
    }
    let mut profiles = json!({});
    for (key, rows) in &groups {
        profiles[*key] = compare(rows, &starts)
    }
    json!({"status":if groups.is_empty(){"insufficient"}else{"observed"},"counts":totals,"next_step_recheck":paths,"by_profile":profiles,"sent":0,"time_saved":null,"range_usefulness":null,"automatic_promotion":false})
}
