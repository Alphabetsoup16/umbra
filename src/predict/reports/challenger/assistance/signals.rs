//! Per-stream evidence kept in memory only during replay.
use super::{V, WINDOW, json, list, n, profile, rate, s};
use crate::predict::reports::decisions::REQUESTS;

type Histogram = [usize; REQUESTS.len()];
fn label(v: &V) -> Option<usize> {
    REQUESTS.iter().position(|&x| x == s(v))
}
fn majority(h: &Histogram) -> Option<usize> {
    let best = *h.iter().max()?;
    (h.iter().sum::<usize>() >= 5 && h.iter().filter(|&&x| x == best).count() == 1)
        .then(|| h.iter().position(|&x| x == best))
        .flatten()
}

#[derive(Default)]
struct Attention {
    goals: [Histogram; REQUESTS.len()],
    contexts: [[Histogram; 5]; REQUESTS.len()],
    eligible: usize,
    graded: usize,
    objective: usize,
    disagreements: usize,
    base: usize,
    contextual: usize,
    recorded: usize,
    gains: usize,
    losses: usize,
}
#[derive(Default)]
struct Repeat {
    issued: usize,
    failed: usize,
    recovered: usize,
}
impl Repeat {
    fn report(&self) -> V {
        json!({"issued":self.issued,"failed_again":self.failed,"recovered":self.recovered,
            "unresolved":self.issued-self.failed-self.recovered,
            "failure_rate":rate(self.failed,self.failed+self.recovered)})
    }
}

#[derive(Default)]
struct Memory {
    opportunities: usize,
    stale_cutoffs: usize,
    matched: usize,
    same: usize,
    recent: usize,
    retained: usize,
    wins: usize,
    losses: usize,
}
#[derive(Default)]
pub(super) struct Signals {
    attention: Attention,
    repeats: [Repeat; 2],
    memory: Memory,
}

#[derive(Default)]
pub(super) struct Trail<'a> {
    goal: Option<usize>,
    // One of no work, investigation, edit, pass, failure.
    context: usize,
    failure: Option<Failure<'a>>,
    recent: [Option<&'a V>; 8],
}
struct Failure<'a> {
    profile: &'a str,
    at: i64,
    steps: u8,
    edited: bool,
    warning: Option<usize>,
}

impl Trail<'_> {
    pub(super) fn start(e: &V) -> Self {
        Self {
            goal: label(&e["intent"]),
            ..Self::default()
        }
    }
}

fn reference(e: &V) -> Option<&str> {
    let items = match s(&e["action"]) {
        "edit" if e["tracked"] == true => &e["edits"],
        "inspect" => &e["observed"],
        _ => return None,
    };
    (list(items).len() == 1 && super::has_reference(items)).then(|| s(&items[0]))
}

impl Signals {
    // A direct, recorded follow-up closes the old turn even if the new goal
    // resets the stream. Never use the new goal as an input to its prediction.
    pub(super) fn follow(&mut self, t: &Trail, e: &V, train: bool) {
        let f = &e["follow"];
        if e["action"] == "correction"
            || f["redirect"] != false
            || !f["delay"].as_i64().is_some_and(|d| (0..=1800).contains(&d))
        {
            return;
        }
        let (Some(goal), Some(actual), Some(recorded)) =
            (t.goal, label(&f["actual"]), label(&f["baseline"]))
        else {
            return;
        };
        let a = &mut self.attention;
        if train {
            a.goals[goal][actual] += 1;
            a.contexts[goal][t.context][actual] += 1;
            return;
        }
        a.eligible += 1;
        if let (Some(base), Some(pick)) = (
            majority(&a.goals[goal]),
            majority(&a.contexts[goal][t.context]),
        ) {
            a.graded += 1;
            a.objective += usize::from(goal == actual);
            a.disagreements += usize::from(goal != pick);
            a.base += usize::from(base == actual);
            a.contextual += usize::from(pick == actual);
            a.recorded += usize::from(recorded == actual);
            a.gains += usize::from(base != actual && pick == actual);
            a.losses += usize::from(base == actual && pick != actual);
        }
    }

    pub(super) fn step<'a>(&mut self, t: &mut Trail<'a>, e: &'a V, train: bool) {
        let action = s(&e["action"]);
        if !train {
            self.recheck(t, e);
            if let Some(goal) = t.goal {
                self.memory.score(&t.recent, e, REQUESTS[goal]);
                t.recent.rotate_right(1);
                t.recent[0] = Some(e);
            }
        }
        t.context = match action {
            "check" if e["origin"] == "runner" && profile(&e["profile"]) => {
                match s(&e["outcome"]) {
                    "passed" => 3,
                    "failed" => 4,
                    _ => 0,
                }
            }
            "check" => 0,
            "edit" => 2,
            _ if t.context == 0 => 1,
            _ => t.context,
        };
    }
    fn recheck<'a>(&mut self, t: &mut Trail<'a>, e: &'a V) {
        let at = n(&e["at"]);
        let prior = t
            .failure
            .take()
            .filter(|f| f.steps < 8 && (0..=WINDOW).contains(&at.saturating_sub(f.at)));
        if e["action"] != "check" {
            if let Some(mut f) = prior {
                f.steps += 1;
                f.edited |= e["action"] == "edit";
                t.failure = Some(f)
            }
            return;
        }
        if e["origin"] != "runner"
            || !profile(&e["profile"])
            || !matches!(s(&e["outcome"]), "passed" | "failed")
        {
            return;
        }
        let failed = e["outcome"] == "failed";
        let key = s(&e["profile"]);
        let mut warning = None;
        if let Some(f) = prior.filter(|f| f.profile == key) {
            if let Some(group) = f.warning {
                let g = &mut self.repeats[group];
                g.failed += usize::from(failed);
                g.recovered += usize::from(!failed);
            }
            if failed {
                let group = usize::from(f.edited);
                self.repeats[group].issued += 1;
                warning = Some(group)
            }
        }
        if failed {
            t.failure = Some(Failure {
                profile: key,
                at,
                steps: 0,
                edited: false,
                warning,
            })
        }
    }
    pub(super) fn report(&self) -> V {
        let a = &self.attention;
        let m = &self.memory;
        json!({
          "attention":{"target":"direct_follow_up_category","authorship":"unknown","eligible":a.eligible,
              "objective_hits":a.objective,"objective_disagreements":a.disagreements,"matched":a.graded,"abstained":a.eligible-a.graded,"request_only_hits":a.base,
              "context_hits":a.contextual,"recorded_baseline_hits":a.recorded,"wins":a.gains,"losses":a.losses},
          "progress":{"without_edit":self.repeats[0].report(),"after_edit":self.repeats[1].report(),
              "warnings_avoided":self.repeats[1].issued,"missed_repeats":self.repeats[1].failed,
              "false_alarms_avoided":self.repeats[1].recovered},
          "residual_memory":{"slots":2,"opportunities":m.opportunities,"matched":m.matched,
              "stale_cutoffs":m.stale_cutoffs,"same_selection":m.same,"recency_hits":m.recent,"retained_hits":m.retained,
              "wins":m.wins,"losses":m.losses}
        })
    }
}

impl Memory {
    fn score(&mut self, trail: &[Option<&V>; 8], e: &V, goal: &str) {
        let (Some(target), Some(focus)) = (reference(e), crate::predict::focus(goal)) else {
            return;
        };
        self.opportunities += 1;
        let mut last = None;
        let mut second = None;
        let mut important = None;
        for old in trail.iter().flatten() {
            if !(0..=WINDOW).contains(&n(&e["at"]).saturating_sub(n(&old["at"]))) {
                self.stale_cutoffs += 1;
                break;
            }
            // An unidentified edit may have invalidated any earlier evidence.
            if old["action"] == "edit" && reference(old).is_none() {
                self.stale_cutoffs += 1;
                break;
            }
            let Some(id) = reference(old) else { continue };
            if last.is_none() {
                last = Some(id);
                continue;
            }
            if last == Some(id) {
                continue;
            }
            second.get_or_insert(id);
            if old["action"] == focus {
                important = Some(id);
                break;
            }
        }
        let Some(recent) = second else { return };
        let keep = important.unwrap_or(recent);
        self.matched += 1;
        self.same += usize::from(keep == recent);
        let a = last == Some(target) || recent == target;
        let b = last == Some(target) || keep == target;
        self.recent += usize::from(a);
        self.retained += usize::from(b);
        self.wins += usize::from(!a && b);
        self.losses += usize::from(a && !b);
    }
}
