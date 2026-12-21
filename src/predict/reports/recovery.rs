//! Replay after failed checks. Missing targets remain ungraded.
use super::research::{CASES, SESSIONS};
use super::*;
struct Case<'a> {
    start: i64,
    end: i64,
    sid: &'a str,
    mask: i64,
    same: bool,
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
// One equal vote per development session. A long run cannot outweigh
// the rest of the project. No observations leave this project/host/profile.
fn pair_hit(row: &Case) -> Option<i64> {
    if row.mask != 3 || row.same {
        return None;
    }
    match row.label {
        Some((hit @ 0..=2, 5..=60)) => Some(hit),
        _ => None,
    }
}

fn personalized(dev: &[&Case], test: &[&Case]) -> V {
    let mut votes = Map::new();
    let mut support = 0;
    for row in dev {
        if let Some(hit) = pair_hit(row) {
            support += 1;
            let tally = votes.entry(row.sid).or_insert([0_usize; 3]);
            tally[hit as usize] += 1;
        }
    }
    let mut wins = [0_usize; 3];
    for counts in votes.values() {
        let total = counts.iter().sum::<usize>();
        let winner = (1..=2).find(|&i| counts[i] * 2 > total).unwrap_or(0);
        wins[winner] += 1;
    }
    let selected = if support >= CASES && votes.len() >= SESSIONS {
        (1..=2).find(|&i| wins[i] * 4 >= 3 * votes.len())
    } else {
        None
    };
    let mut results = json!({"eligible":0,"unknown":0,"graded":0,"offered":0,"hits":0,
        "receipt_hits":0,"prepared_hits":0,"gained":0,"lost":0});
    for row in test {
        if row.mask != 3 || row.same {
            continue;
        }
        inc(&mut results, "eligible");
        if selected.is_some() {
            inc(&mut results, "offered");
        }
        let Some(hit) = pair_hit(row) else {
            inc(&mut results, "unknown");
            continue;
        };
        inc(&mut results, "graded");
        if hit == 1 {
            inc(&mut results, "receipt_hits");
        }
        if hit == 2 {
            inc(&mut results, "prepared_hits");
        }
        if let Some(choice) = selected {
            if hit == choice as i64 {
                inc(&mut results, "hits");
            }
            if choice == 2 && hit == 2 {
                inc(&mut results, "gained");
            }
            if choice == 2 && hit == 1 {
                inc(&mut results, "lost");
            }
        }
    }
    json!({"development":{"sessions":votes.len(),"graded":support,"receipt":wins[1],
        "prepared":wins[2],"undecided":wins[0]},"choice":match selected {
            Some(1)=>"receipt",Some(2)=>"prepared",_=>"abstain"
        },"holdout":results,"sent":0,"automatic_promotion":false})
}

// Estimate whether one location preserves the evidence available from two.
// Only distinct, timely, resolved pairs inform the frozen choice.
fn width(dev: &[&Case], test: &[&Case]) -> V {
    let mut sessions = Set::new();
    let (mut support, mut common) = (0, 3);
    for row in dev {
        if let Some(hit) = pair_hit(row) {
            sessions.insert(row.sid);
            support += 1;
            common &= hit;
        }
    }
    let chosen = if support >= CASES && sessions.len() >= SESSIONS && matches!(common, 1 | 2) {
        common
    } else {
        3
    };
    let mut out = json!({"simulation":true,"sent":0,"support":support,
        "sessions":sessions.len(),"on_disagreement":match chosen {
            1=>"receipt",2=>"prepared",_=>"pair"
        },"holdout":{}});
    let counts = &mut out["holdout"];
    for row in test {
        let pair = row.mask == 3 && !row.same;
        let selection = if pair { chosen } else { row.mask };
        inc(counts, if pair && chosen == 3 { "two" } else { "one" });
        let Some((hit, age)) = row.label else {
            inc(counts, "ungraded");
            continue;
        };
        if !(5..=60).contains(&age) {
            inc(counts, "outside_window");
        } else if hit & !row.mask != 0 || (row.mask == 3 && hit != 0 && (hit == 3) != row.same) {
            inc(counts, "inconsistent");
        } else if hit == 0 {
            inc(counts, "neither");
        } else if hit & selection == 0 {
            inc(counts, "lost");
        } else {
            inc(counts, "retained");
        }
    }
    out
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
    out["evidence_width"] = width(&dev, &test);
    out["personalized_rank"] = personalized(&dev, &test);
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
// Choose at the failure, before looking at the next read. Two distinct
// candidates collide. Both are still eligible for the preparation control.
#[derive(Default)]
struct Timing {
    prepared: usize,
    ready: usize,
    collisions: usize,
    issued: usize,
    unknown: usize,
    late: usize,
    stale: usize,
    hits: usize,
    wrong: usize,
    interrupted: usize,
}
impl Timing {
    fn observe(&mut self, mask: i64, same: bool, read: Option<(i64, i64)>, stopped: bool) {
        if !(1..=3).contains(&mask) {
            return;
        }
        self.prepared += 1;
        if read.is_some_and(|(hits, age)| hits & mask != 0 && (5..=60).contains(&age)) {
            self.ready += 1;
        }
        if mask == 3 && !same {
            self.collisions += 1;
            return;
        }
        self.issued += 1;
        match read {
            None if stopped => self.interrupted += 1,
            None => self.unknown += 1,
            Some((_, 0..=4)) => self.late += 1,
            Some((_, 61..)) => self.stale += 1,
            Some((hits, _)) if hits & mask != 0 => self.hits += 1,
            _ => self.wrong += 1,
        }
    }
    fn report(&self) -> V {
        json!({"simulation":true,"silence":{"sent":0,"net":0},
    "prepare_only":{"sent":0,"attempts":self.prepared,"timely_read_matches":self.ready},
    "one_hint":{"hypothetical":self.issued,"collisions_suppressed":self.collisions,
    "timely_matches":self.hits,"wrong":self.wrong,"late":self.late,"stale":self.stale,
    "interrupted":self.interrupted,"unknown":self.unknown,
    "observed_net":self.hits as i64-2*(self.wrong+self.late+self.stale+self.interrupted) as i64}})
    }
}
fn interrupted(e: &V) -> bool {
    e["resumed"] == true
        || e["linked"] == true
        || e["exposed"] == true
        || e["blind_break"] == true
        || e["assigned"] == false
        || e["omit"].as_array().is_some_and(|v| !v.is_empty())
}
pub(super) fn summary(seq: &Series) -> V {
    let mut starts = Map::new();
    let mut groups: Map<&str, Vec<Case>> = Map::new();
    let mut totals = json!({});
    let mut timing = Timing::default();
    let mut repairs = json!({});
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
        if e["origin"] != "runner"
            || !profile(&e["profile"])
            || !matches!(s(&e["outcome"]), "passed" | "failed")
        {
            inc(&mut totals, "inconclusive");
            continue;
        }
        if e["outcome"] != "failed" {
            continue;
        }
        inc(&mut totals, "verification_failures");
        let options = &e["experiment"];
        if sid.is_empty() || interrupted(e) {
            inc(&mut totals, "unrecorded");
            continue;
        }
        let mut edited = false;
        let mut first = "unobserved";
        let mut result = "unknown";
        let mut label = None;
        let mut stopped = false;
        let mut end = at;
        for (distance, other) in seq.next(i, 8).enumerate() {
            let age = n(&other["at"]) - at;
            if !(0..=300).contains(&age)
                || matches!(s(&other["origin"]), "request" | "lifecycle")
                || interrupted(other)
                || s(&other["session"]) != sid
            {
                stopped = true;
                break;
            }
            edited |=
                other["action"] == "edit" && other["origin"] == "tool" && other["tracked"] == true;
            end = at + age;
            if distance == 0 {
                first = s(&other["action"])
            }
            let read = &other["experiment"]["read"];
            if label.is_none()
                && other["action"] == "inspect"
                && read[0] == distance + 1
                && read[1] == age
                && read[2].as_i64().is_some_and(|x| (0..=3).contains(&x))
            {
                label = Some((n(&read[2]), age))
            }
            if other["action"] == "check" {
                if other["origin"] == "runner"
                    && other["profile"] == e["profile"]
                    && matches!(s(&other["outcome"]), "passed" | "failed")
                {
                    result = s(&other["outcome"])
                }
                break;
            }
        }
        inc(
            &mut repairs[if edited {
                "after_tracked_edit"
            } else {
                "without_tracked_edit"
            }],
            result,
        );
        let Some(mask @ 0..=3) = options["options"].as_i64() else {
            inc(&mut totals, "unrecorded");
            continue;
        };
        inc(&mut paths[first], result);
        timing.observe(mask, options["same_file"] == true, label, stopped);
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
            same: options["same_file"] == true,
            label,
        });
    }
    let mut profiles = json!({});
    for (key, rows) in &groups {
        profiles[*key] = compare(rows, &starts)
    }
    json!({"status":if groups.is_empty(){"insufficient"}else{"observed"},"counts":totals,"timing":timing.report(),"repair":repairs,"next_step_recheck":paths,"by_profile":profiles,"sent":0,"time_saved":null,"range_usefulness":null,"automatic_promotion":false})
}

#[cfg(test)]
mod width_tests {
    use super::*;

    fn failure(sid: &str, hit: i64) -> Case<'_> {
        Case {
            start: 0,
            end: 6,
            sid,
            mask: 3,
            same: false,
            label: Some((hit, 6)),
        }
    }

    #[test]
    fn preserve_both_without_consistent_cross_session_support() {
        let rows: Vec<_> = (0..CASES)
            .map(|i| failure(["a", "b", "c"][i % 3], 1))
            .collect();
        let mut dev: Vec<_> = rows.iter().collect();
        let miss = failure("later", 2);
        assert_eq!(width(&dev, &[&miss])["holdout"]["lost"], 1);
        assert_eq!(width(&dev, &[])["on_disagreement"], "receipt");
        assert_eq!(width(&dev[1..], &[])["on_disagreement"], "pair");
        assert_eq!(width(&[&rows[0]; CASES], &[])["on_disagreement"], "pair");
        dev.push(&miss);
        assert_eq!(width(&dev, &[&miss])["holdout"]["retained"], 1);
        dev.pop();
        let neither = failure("d", 0);
        dev.push(&neither);
        assert_eq!(width(&dev, &[])["on_disagreement"], "pair");
    }

    #[test]
    fn ranking_weights_sessions_and_freezes_before_evaluation() {
        let rows = [
            failure("long", 1),
            failure("x", 2),
            failure("y", 2),
            failure("z", 2),
        ];
        let mut dev = vec![&rows[0]; 40];
        dev.extend(rows[1..].iter());
        let mut unknown = failure("new", 1);
        unknown.label = None;
        let test = [failure("p", 1), failure("q", 2), failure("r", 0), unknown];
        let result = personalized(&dev, &test.iter().collect::<Vec<_>>());
        assert_eq!(result["choice"], "prepared");
        assert_eq!(
            result["holdout"],
            json!({"eligible":4,"unknown":1,"graded":3,
            "offered":4,"hits":1,"receipt_hits":1,"prepared_hits":1,"gained":1,"lost":1})
        );
        assert_eq!(personalized(&dev[..42], &[])["choice"], "abstain");
        assert_eq!(personalized(&dev[..40], &[])["choice"], "abstain");
        let missing = failure("unresolved", 0);
        dev.push(&missing);
        assert_eq!(personalized(&dev, &[])["choice"], "abstain");
    }

    #[test]
    fn same_location_and_invalid_outcomes_cannot_teach_a_preference() {
        let mut same = failure("a", 3);
        same.same = true;
        let mut unknown = failure("b", 1);
        unknown.label = None;
        let mut stale = failure("c", 1);
        stale.label = Some((1, 61));
        let bad = failure("d", 3);
        let rows = [&same, &unknown, &stale, &bad];
        let result = width(&rows, &rows);
        assert_eq!(result["support"], 0);
        assert_eq!(
            result["holdout"],
            json!({"one":1,"two":3,"retained":1,"ungraded":1,
            "outside_window":1,"inconsistent":1})
        );
        assert_eq!(result["sent"], 0);
    }
}
