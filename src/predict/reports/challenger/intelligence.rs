//! One-pass evaluation over the existing blind next-tool forecasts.
//! Select on the prefix only. A new stream is not necessarily a new conversation.
use super::{ACTIONS, Action, Dist, N, Prediction, Score, Set, V, json, n, s, winner};
use crate::predict::reports::{profile, rate};

// Append only. Episodes store one-based plan codes.
const PLAN_FIELDS: [&str; 16] = [
    "direct",
    "complete",
    "partial",
    "ordinary",
    "listed",
    "location",
    "focused",
    "with_constants",
    "with_helper",
    "with_chain",
    "local_trace",
    "local_outline",
    "discovered",
    "discovered_bundle",
    "missing_only",
    "reuse_recent",
];
const MODELS: [&str; 5] = ["frequency", "repeat", "bayes", "linear", "grounded"];
const K: usize = MODELS.len();

#[derive(Default)]
struct Contest {
    cases: usize,
    models: [Score; K],
}
impl Contest {
    fn grade(&mut self, choices: &[Dist; K], actual: Action) {
        self.cases += 1;
        for (score, choice) in self.models.iter_mut().zip(choices) {
            score.grade(*choice, actual);
        }
    }
    fn best(&self) -> usize {
        // Prefer the simpler baseline on exact ties.
        (0..K)
            .min_by(|&a, &b| self.models[a].brier.total_cmp(&self.models[b].brier))
            .unwrap()
    }
    fn report(&self) -> V {
        let mut scores = json!({});
        for (name, model) in MODELS.iter().zip(&self.models) {
            scores[*name] = model.report(self.cases);
        }
        scores
    }
}

#[derive(Default)]
struct Evaluation {
    scores: Contest,
    selected: Score,
    picks: [usize; K],
    live_cases: usize,
    live_hits: usize,
    matched_hits: usize,
}
impl Evaluation {
    fn grade(&mut self, p: &Prediction, choices: &[Dist; K], index: usize, actual: Action) {
        self.scores.grade(choices, actual);
        self.picks[index] += 1;
        let hit = self.selected.grade(choices[index], actual);
        if let Some(live) = p.incumbent {
            self.live_cases += 1;
            self.live_hits += usize::from(live.0 == actual.0);
            self.matched_hits += usize::from(hit);
        }
    }
    fn report(&self) -> V {
        let mut picks = json!({});
        for (name, count) in MODELS.iter().zip(self.picks) {
            picks[*name] = json!(count)
        }
        json!({"cases":self.scores.cases,"baselines":self.scores.report(),
          "selected":self.selected.report(self.scores.cases),"selections":picks,
          "matched":{"cases":self.live_cases,"incumbent_hits":self.live_hits,"selected_hits":self.matched_hits}})
    }
}

// A run retains exactly its action, count and span. Only the current run per
// stream is needed. Raw observations stay available for full-fidelity replay.
#[derive(Default)]
struct Runs {
    events: usize,
    runs: usize,
    longest: usize,
    seconds: i64,
    transitions: [[usize; N]; N],
    exits: [[usize; N]; N],
    exit_cases: usize,
    exit_hits: usize,
}
impl Runs {
    fn start(&mut self) {
        self.events += 1;
        self.runs += 1;
        self.longest = self.longest.max(1);
    }
    fn extend(&mut self, p: &Prediction, actual: Action, at: i64, len: usize) -> usize {
        let a = p.repeat.0;
        self.transitions[a][actual.0] += 1;
        if a == actual.0 {
            self.events += 1;
            self.seconds += at - p.at;
            self.longest = self.longest.max(len + 1);
            return len + 1;
        }
        self.exits[a][actual.0] += 1;
        1
    }
    fn report(&self) -> V {
        let mut edges = json!({});
        for (i, row) in self.transitions.iter().enumerate() {
            for (j, count) in row.iter().enumerate() {
                if *count > 0 {
                    edges[ACTIONS[i]][ACTIONS[j]] = json!(count)
                }
            }
        }
        json!({"events":self.events,"runs":self.runs,"within_run_seconds":self.seconds,
        "longest":self.longest,"repeat_fraction":rate(self.events-self.runs,self.events),
        "transitions":edges,"next_distinct":{"cases":self.exit_cases,"hits":self.exit_hits}})
    }
}

// One short, prospective window per stream. Prior starts supply a
// deliberately naive baseline. No carryover between projects or sessions.
struct Window<'a> {
    session: &'a str,
    at: i64,
    first: Option<Action>,
    previous: Option<Action>,
    checked: bool,
}
#[derive(Default)]
struct Windows<'a> {
    active: super::Map<&'a str, Window<'a>>,
    worked: usize,
    pairs: usize,
    repeats: usize,
    passed: usize,
    failed: usize,
    corrections: usize,
}
impl<'a> Windows<'a> {
    fn record(&mut self, e: &'a V, start: bool) {
        let sid = s(&e["sid"]);
        let session = s(&e["session"]);
        let at = n(&e["at"]);
        let prior = self.active.remove(sid);
        if sid.is_empty()
            || session.is_empty()
            || e["assigned"] != true
            || e["linked"] == true
            || at <= 0
        {
            return;
        }
        let prior = prior.filter(|w| {
            w.session == session
                && e["blind_break"] != true
                && (0..=300).contains(&at.saturating_sub(w.at))
        });
        if start {
            self.active.insert(
                sid,
                Window {
                    session,
                    at,
                    first: None,
                    previous: prior.and_then(|w| w.first),
                    checked: false,
                },
            );
            return;
        }
        let Some(mut w) = prior else { return };
        if e["origin"] == "request" {
            self.corrections += usize::from(w.first.is_some() && e["action"] == "correction");
            return;
        }
        if e["reset"] == true
            || e["resumed"] == true
            || !matches!(s(&e["origin"]), "tool" | "runner")
        {
            return;
        }
        let Some(action) = Action::parse(&e["action"]) else {
            return;
        };
        if w.first.is_none() {
            self.worked += 1;
            if let Some(previous) = w.previous {
                self.pairs += 1;
                self.repeats += usize::from(previous.0 == action.0);
            }
            w.first = Some(action);
        }
        // First conclusive, typed receipt only. Later checks cannot turn
        // the same request into more samples or overwrite its first failure.
        if !w.checked && e["origin"] == "runner" && e["action"] == "check" && profile(&e["profile"])
        {
            match s(&e["outcome"]) {
                "passed" => {
                    self.passed += 1;
                    w.checked = true
                }
                "failed" => {
                    self.failed += 1;
                    w.checked = true
                }
                _ => {}
            }
        }
        self.active.insert(sid, w);
    }
    fn report(&self) -> V {
        json!({"worked":self.worked,"comparable_starts":self.pairs,"same_first_operation":self.repeats,
        "different_first_operation":self.pairs-self.repeats,"first_check_passed":self.passed,
        "first_check_failed":self.failed,"no_conclusive_check":self.worked-self.passed-self.failed,
        "correction_followups":self.corrections})
    }
}

// A task is an observed segment, never a new independent session.
// Count at most one first operation per direct request in its original stream.
#[derive(Default)]
struct Collection<'a> {
    context: [usize; 3],
    plans: [usize; PLAN_FIELDS.len()],
    windows: Windows<'a>,
    pending: super::Map<&'a str, (&'a str, i64, bool)>,
    sessions: super::Map<&'a str, (usize, u16)>,
    routes: std::collections::BTreeMap<&'a str, usize>,
    starts: usize,
    worked: usize,
    resets: usize,
    shifts: usize,
    first_ops: usize,
    incomplete: usize,
}
impl<'a> Collection<'a> {
    fn record(&mut self, e: &'a V) {
        let sid = s(&e["sid"]);
        let session = s(&e["session"]);
        let at = n(&e["at"]);
        let previous = self.pending.remove(sid);
        let starts = e["origin"] == "request"
            && (e["boundary"] == "task"
                || self
                    .sessions
                    .get(session)
                    .is_none_or(|(count, _)| *count == 0));
        self.windows.record(e, starts);
        if session.is_empty() || sid.is_empty() || e["assigned"] != true {
            return;
        }
        if e["origin"] == "request"
            && let Some(code @ 1..=3) = e["context_v1"].as_u64()
        {
            self.context[code as usize - 1] += 1;
        }
        if e["origin"] == "request"
            && let Some(code) = e["context_v2"].as_u64()
            && (1..=PLAN_FIELDS.len() as u64).contains(&code)
        {
            self.plans[code as usize - 1] += 1;
        }
        let route = s(&e["route"]);
        if matches!(
            route,
            "thread"
                | "named"
                | "UserPromptSubmit"
                | "SessionStart"
                | "PreInvocation"
                | "native"
                | "shell"
                | "edit"
                | "edit_echo"
                | "batch"
        ) {
            *self.routes.entry(route).or_default() += 1;
        }
        let (count, mask) = self.sessions.entry(session).or_default();
        if matches!(s(&e["origin"]), "tool" | "runner")
            && let Some(a) = Action::parse(&e["action"])
        {
            *mask |= 1 << a.0;
        }
        if e["linked"] == true {
            return;
        }
        if e["origin"] == "request" {
            if route.is_empty() {
                self.incomplete += 1
            }
            let explicit = e["boundary"] == "task";
            self.resets += usize::from(explicit);
            self.shifts += usize::from(e["boundary"] == "goal");

            *count += 1;
            self.starts += usize::from(starts);
            self.pending.insert(sid, (session, at, starts));
        } else if let Some((owner, start, task)) = previous
            && session == owner
            && e["blind_break"] != true
            && e["reset"] != true
            && e["resumed"] != true
            && matches!(s(&e["origin"]), "tool" | "runner")
            && Action::parse(&e["action"]).is_some()
            && (0..=300).contains(&at.saturating_sub(start))
        {
            self.first_ops += 1;
            self.worked += usize::from(task);
        }
    }
    fn report(self) -> V {
        let mut single = 0;
        let mut mixed = 0;
        let mut edits_only = 0;
        let mut missing = 0;
        let edit = 1 << ACTIONS.iter().position(|v| *v == "edit").unwrap();
        for &(count, actions) in self.sessions.values() {
            if actions == 0 {
                continue;
            }
            single += usize::from(actions.count_ones() == 1);
            mixed += usize::from(actions.count_ones() > 1);
            edits_only += usize::from(actions == edit);
            missing += usize::from(count == 0);
        }
        json!({"operation_sessions":{"single_kind":single,"mixed":mixed,"edit_only":edits_only,"without_direct_request":missing},
            "context_v2":PLAN_FIELDS.into_iter().zip(self.plans).collect::<std::collections::BTreeMap<_,_>>(),
            "context_v1":{"source_fact":self.context[0],"prepared":self.context[1],"ordinary":self.context[2],"delivered":0},
            "task_windows":self.windows.report(),"routes":self.routes,"requests_without_route":self.incomplete,
            "request_sessions":self.sessions.values().filter(|(count,_)|*count>0).count(),"multi_request_sessions":self.sessions.values().filter(|(count,_)|*count>1).count(),
            "first_operations":self.first_ops,"task_starts":self.starts,"task_first_operations":self.worked,
            "task_resets":self.resets,"goal_shifts":self.shifts})
    }
}

#[derive(Default)]
pub(super) struct Audit<'a> {
    cut: usize,
    collection: Collection<'a>,
    prefix: Set<&'a str>,
    assistance: super::assistance::Replay<'a>,
    training: Contest,
    contexts: [Contest; N],
    held: Set<&'a str>,
    all: Evaluation,
    switches: Evaluation,
    excluded: usize,
    runs: Runs,
    actions: [usize; N],
    checks: [usize; 3],
    steps: [usize; 4],
    requests: usize,
    linked: usize,
    corrections: usize,
    reviews: usize,
    choices: crate::predict::preferences::Comparisons,
    frozen: crate::predict::preferences::Frozen<'a>,
}
pub(super) struct Pending<'a> {
    pub(super) session: &'a str,
    len: usize,
    exit: Option<usize>,
    failed: bool,
}
impl<'a> Audit<'a> {
    pub fn new(count: usize) -> Self {
        Self {
            cut: count * 7 / 10,
            ..Self::default()
        }
    }
    pub fn record(&mut self, i: usize, e: &'a V, prior: Option<&Prediction>) {
        self.collection.record(e);
        let session = s(&e["session"]);
        if i < self.cut && !session.is_empty() {
            self.prefix.insert(session);
        }
        if i < self.cut || !self.prefix.contains(session) {
            self.assistance.record(e, i < self.cut);
            self.frozen.observe(e, i < self.cut);
        }
        if e["linked"] == true {
            self.linked += usize::from(e["boundary_only"] != true);
        } else if e["origin"] == "request" {
            self.requests += 1;
            if e["intent"] == "review"
                && !session.is_empty()
                && prior.is_some_and(|p| {
                    ACTIONS[p.repeat.0] == "edit"
                        && (0..=300).contains(&n(&e["at"]).saturating_sub(p.at))
                })
            {
                self.reviews += 1;
            }
            self.corrections += usize::from(e["action"] == "correction");
            self.choices.record(e);
        }
    }
    pub fn issue(&mut self, e: &'a V, action: Action, len: usize) -> Pending<'a> {
        self.actions[action.0] += 1;
        if len == 1 {
            self.runs.start()
        }
        let verified = e["origin"] == "runner" && e["action"] == "check" && profile(&e["profile"]);
        if e["origin"] == "runner" && e["action"] == "check" {
            let index = match (verified, s(&e["outcome"])) {
                (true, "passed") => 0,
                (true, "failed") => 1,
                _ => 2,
            };
            self.checks[index] += 1;
        }
        let counts = self.runs.exits[action.0];
        let exit = counts
            .iter()
            .any(|&x| x > 0)
            .then(|| winner(counts.map(|x| x as f64)));
        Pending {
            session: s(&e["session"]),
            len,
            exit,
            failed: verified && e["outcome"] == "failed",
        }
    }
    pub fn resolve(
        &mut self,
        i: usize,
        e: &V,
        p: &Prediction,
        prior: Pending<'a>,
        full: Dist,
        actual: Action,
    ) -> usize {
        let a = p.repeat.0;
        let at = n(&e["at"]);
        let switched = a != actual.0;
        if switched && let Some(exit) = prior.exit {
            self.runs.exit_cases += 1;
            self.runs.exit_hits += usize::from(exit == actual.0);
        }
        let len = self.runs.extend(p, actual, at, prior.len);
        match (ACTIONS[a], ACTIONS[actual.0]) {
            ("edit", "attempt") => self.steps[0] += 1,
            ("edit", "check") if e["origin"] == "runner" => self.steps[1] += 1,
            ("check", "search" | "inspect") if prior.failed => self.steps[2] += 1,
            ("search" | "inspect", "edit") => self.steps[3] += 1,
            _ => {}
        }
        let mut repeat = [0.; N];
        repeat[a] = 1.;
        let choices = [p.frequency, repeat, p.bayes, p.linear, full];
        if i < self.cut {
            self.training.grade(&choices, actual);
            self.contexts[a].grade(&choices, actual);
        } else if prior.session.is_empty()
            || prior.session != s(&e["session"])
            || self.prefix.contains(prior.session)
            || self.training.cases == 0
        {
            self.excluded += 1;
        } else {
            self.held.insert(prior.session);
            let local = &self.contexts[a];
            let index = if local.cases >= 20 {
                local.best()
            } else {
                self.training.best()
            };
            self.all.grade(p, &choices, index, actual);
            if switched {
                self.switches.grade(p, &choices, index, actual)
            }
        }
        len
    }
    pub fn report(self) -> V {
        let mut tools = json!({});
        for (label, count) in ACTIONS.iter().zip(self.actions) {
            tools[*label] = json!(count)
        }
        let mut requests = json!({"direct":self.requests,"linked":self.linked,
            "corrections":self.corrections,"authorship":"unknown","approval":"unmeasured"});
        self.choices.report(&mut requests);
        requests["later_preferences"] = self.frozen.report();
        json!({"version":1,"automatic_promotion":false,
          "behavior":{"actions":tools,"single_action":self.actions.iter().filter(|&&n|n>0).count()==1,
            "runs":self.runs.report(),"edit_to_attempt":self.steps[0],"edit_to_runner":self.steps[1],
            "failure_to_investigation":self.steps[2],"investigation_to_edit":self.steps[3],"edit_to_review_request":self.reviews},
          "selection":{"prefix_events":self.cut,"training_cases":self.training.cases,
            "excluded_tail_pairs":self.excluded,"independent_sessions":self.held.len(),
            "all":self.all.report(),"switches":self.switches.report()},
          "runner":{"passed":self.checks[0],"failed":self.checks[1],"other":self.checks[2]},
          "collection":self.collection.report(),"assistance": self.assistance.report(), "requests":requests})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn windows_count_first_results_once_and_do_not_bridge_gaps() {
        let rows:Vec<_>=[("request","review"),("tool","edit"),("runner","check"),("runner","check"),
            ("request","review"),("tool","inspect"),("request","correction"),("request","review"),("tool","edit"),
            ("request","review"),("tool","inspect"),("runner","check"),("tool","edit")]
            .iter().enumerate().map(|(i,(origin,action))|{
                json!({"assigned":true,"session":if i==12{"other"}else{"one"},"sid":"s","at":100+i,
                "origin":origin,"action":action,"boundary":if [4,7,9].contains(&i){"task"}else{""},
                "blind_break":i==9,"profile":if i==11{"group"}else{"go"},"outcome":if i==2{"failed"}else{"passed"}})
            }).collect();
        let mut c = Collection::default();
        for row in &rows {
            c.record(row)
        }
        let result = c.report();
        assert_eq!(
            result["task_windows"],
            json!({"worked":4,"comparable_starts":1,"same_first_operation":0,
            "different_first_operation":1,"first_check_passed":0,"first_check_failed":1,"no_conclusive_check":3,"correction_followups":1})
        );
        assert_eq!(
            result["operation_sessions"],
            json!({"mixed":1,"single_kind":1,"edit_only":1,"without_direct_request":1})
        );
    }

    #[test]
    fn tasks_do_not_create_sessions_or_cross_missing_work() {
        let rows:Vec<_>=(0..8).flat_map(|i|{
        let mut request=json!({"origin":"request","sid":"s","session":"one","assigned":true,"at":100,"route":"thread"});
        let mut op=json!({"origin":"tool","sid":"s","session":"one","assigned":true,"at":101,"action":"inspect","route":"native"});
        match i {
            1=>request["boundary"]=json!("task"),
            2=>request["boundary"]=json!("goal"),
            3=>request["linked"]=json!(true),
            4=>op["at"]=json!(401),
            5=>op["blind_break"]=json!(true),
            6=>op["session"]=json!("other"),
            7=>{op["at"]=json!(99);op["route"]=json!("private-text")},
            _=>{}
        }
        [request,op]
    }).collect();
        let mut a = Audit::new(rows.len());
        for (i, e) in rows.iter().enumerate() {
            a.record(i, e, None)
        }
        let r = a.report();
        let c = &r["collection"];
        assert_eq!(c["request_sessions"], 1);
        assert_eq!(c["multi_request_sessions"], 1);
        assert_eq!(c["task_starts"], 2);
        assert_eq!(c["task_first_operations"], 2);
        assert_eq!(c["first_operations"], 3);
        assert_eq!(c["goal_shifts"], 1);
        assert_eq!(r["selection"]["independent_sessions"], 0);
        assert!(!r.to_string().contains("private-text"));
    }
}
