//! Blind next-tool experiment. Only the report contains predictions, never a hook.
//! Estimate P(next tool | adjacent tool pair within 30s) separately for each host.
mod assistance;
mod grounding;
mod intelligence;
use super::{Map, Series, Set, V, json, n, s};
use crate::predict::learning::TOOLS as ACTIONS;
const N: usize = ACTIONS.len();
type Dist = [f64; N];
const ORDER: usize = 3;
const CELLS: usize = 1 + N + N * N + N * N * N;
const HALF_LIFE: f64 = 2. * 86400.;
#[derive(Clone, Copy)]
struct Action(usize);
impl Action {
    fn parse(value: &V) -> Option<Self> {
        ACTIONS.iter().position(|a| *a == s(value)).map(Self)
    }
}
#[derive(Clone, Copy, Default)]
struct Context {
    slots: [usize; ORDER + 1],
    len: usize,
}
impl Context {
    fn append(self, a: Action) -> Self {
        let mut next = Self {
            len: (self.len + 1).min(ORDER),
            ..Self::default()
        };
        for i in 1..=next.len {
            next.slots[i] = 1 + a.0 + N * self.slots[i - 1]
        }
        next
    }
    fn keys(&self) -> &[usize] {
        &self.slots[..=self.len]
    }
}
#[derive(Clone, Default)]
struct Cell {
    count: Dist,
    weight: Dist,
    at: i64,
}
impl Cell {
    fn age(&mut self, at: i64) {
        if at > self.at {
            let factor = (-(at - self.at) as f64 / HALF_LIFE).exp2();
            for x in self.count.iter_mut().chain(self.weight.iter_mut()) {
                *x *= factor
            }
            self.at = at;
        }
    }
}
struct Prediction {
    at: i64,
    context: Context,
    repeat: Action,
    frequency: Dist,
    bayes: Dist,
    linear: Dist,
    incumbent: Option<Action>,
}
struct Model(Vec<Cell>);
impl Model {
    fn issue(
        &mut self,
        context: Context,
        repeat: Action,
        at: i64,
        incumbent: Option<Action>,
    ) -> Prediction {
        let mut bayes = [1. / N as f64; N];
        let mut frequency = bayes;
        let mut linear = [0.; N];
        for &key in context.keys() {
            let cell = &mut self.0[key];
            cell.age(at);
            let total = cell.count.iter().sum::<f64>();
            for i in 0..N {
                // Each suffix backs off to the shorter context with four pseudo-observations.
                bayes[i] = (cell.count[i] + 4. * bayes[i]) / (total + 4.);
                linear[i] += cell.weight[i];
            }
            if key == 0 {
                frequency = bayes
            }
        }
        let peak = linear.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let exp = linear.map(|x| (x - peak).exp());
        let sum = exp.iter().sum::<f64>();
        Prediction {
            at,
            context,
            repeat,
            frequency,
            bayes,
            linear: exp.map(|x| x / sum),
            incumbent,
        }
    }
    fn train(&mut self, p: &Prediction, actual: Action, at: i64) {
        for &key in p.context.keys() {
            let cell = &mut self.0[key];
            cell.age(at);
            cell.count[actual.0] += 1.;
            for (i, w) in cell.weight.iter_mut().enumerate() {
                *w += 0.15 * (f64::from(i == actual.0) - p.linear[i]);
            }
        }
    }
}
fn winner(dist: Dist) -> usize {
    (1..N).fold(0, |best, i| if dist[i] > dist[best] { i } else { best })
}
#[derive(Default)]
struct Score {
    hits: usize,
    brier: f64,
}
impl Score {
    fn grade(&mut self, dist: Dist, actual: Action) -> bool {
        let best = winner(dist);
        for (i, value) in dist.iter().enumerate() {
            self.brier += (value - f64::from(i == actual.0)).powi(2);
        }
        let hit = best == actual.0;
        self.hits += usize::from(hit);
        hit
    }
    fn report(&self, cases: usize) -> V {
        json!({"hits":self.hits,"brier":(cases>0).then(||self.brier/cases as f64)})
    }
}
pub(super) fn run(seq: &Series) -> V {
    let mut model = Model(vec![Cell::default(); CELLS]);
    let mut pending = Map::<&str, (Prediction, grounding::Frozen, intelligence::Pending)>::new();
    let mut audit = intelligence::Audit::new(seq.events.len());
    let mut experiment = grounding::Experiment::default();
    let (mut frequency, mut bayes, mut linear) =
        (Score::default(), Score::default(), Score::default());
    let (mut cases, mut repeats) = (0, 0);
    let (mut common, mut live, mut b_hits, mut l_hits, mut f_hits, mut repeat_hits) =
        (0, 0, 0, 0, 0, 0);
    let mut sessions = Set::new();
    let mut streams = Set::new();
    for (i, &e) in seq.events.iter().enumerate() {
        let sid = s(&e["sid"]);
        let prev = pending
            .remove(sid)
            .filter(|(_, _, prior)| e["blind_break"] != true && prior.session == s(&e["session"]));
        audit.record(i, e, prev.as_ref().map(|(p, _, _)| p));
        let prev = prev.filter(|_| e["reset"] != true);
        let Some(actual) = Action::parse(&e["action"]) else {
            continue;
        };
        let at = n(&e["at"]);
        if sid.is_empty() || !matches!(s(&e["origin"]), "tool" | "runner") {
            continue;
        }
        let mut context = Context::default();
        let mut trail = grounding::Trail::default();
        let mut len = 1;
        if let Some((p, frozen, prior)) =
            prev.filter(|(p, _, _)| (0..=30).contains(&at.saturating_sub(p.at)))
        {
            cases += 1;
            streams.insert(sid);
            if let Some(session) = e["session"].as_str().filter(|v| !v.is_empty()) {
                sessions.insert(session);
            }
            repeats += usize::from(p.repeat.0 == actual.0);
            let f = frequency.grade(p.frequency, actual);
            let b = bayes.grade(p.bayes, actual);
            let l = linear.grade(p.linear, actual);
            if let Some(old) = p.incumbent {
                common += 1;
                f_hits += usize::from(f);
                repeat_hits += usize::from(p.repeat.0 == actual.0);
                live += usize::from(old.0 == actual.0);
                b_hits += usize::from(b);
                l_hits += usize::from(l);
            }
            // Crucially, use probabilities frozen when the prior event arrived.
            trail = frozen.trail;
            let full = experiment.resolve(frozen, &p, actual);
            len = audit.resolve(i, e, &p, prior, full, actual);
            model.train(&p, actual, at);
            context = p.context;
        }
        let prediction = model.issue(
            context.append(actual),
            actual,
            at,
            Action::parse(&e["forecast"]["next"]),
        );
        let frozen = experiment.issue(trail, e, &prediction);
        pending.insert(sid, (prediction, frozen, audit.issue(e, actual, len)));
    }
    json!({
        "grounding":experiment.report(),"intelligence":audit.report(),"streams":streams.len(),
        "version":1, "scope":"adjacent_tools_30s", "automatic_promotion":false,
        "cases":cases, "sessions":sessions.len(), "repeat_hits":repeats,
        "frequency":frequency.report(cases), "bayes":bayes.report(cases),
        "linear":linear.report(cases),
        "matched":{
            "cases":common, "incumbent_hits":live, "bayes_hits":b_hits,
            "linear_hits":l_hits, "frequency_hits":f_hits,"repeat_hits":repeat_hits
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    fn evaluate(events: &[V]) -> V {
        run(&Series::new(events.iter().collect()))
    }
    fn step(t: i64, sid: &str, a: &str) -> V {
        json!({"at":t,"sid":sid,"origin":"tool","action":a,"forecast":{"next":"edit"}})
    }
    #[test]
    fn separation_and_sparse_data() {
        let mut v = vec![
            step(1, "a", "search"),
            step(2, "b", "inspect"),
            step(40, "a", "edit"),
            step(30, "a", "check"),
            step(31, "a", "attempt"),
            step(32, "a", "search"),
        ];
        v[4]["reset"] = json!(true);
        v[5]["blind_break"] = json!(true);
        let r = evaluate(&v);
        assert_eq!(r["cases"], 0);
        assert!(r["linear"]["brier"].is_null());
    }
    #[test]
    fn frozen_before_interleaved_outcomes() {
        let r = evaluate(&[
            step(1, "a", "inspect"),
            step(2, "b", "inspect"),
            step(3, "b", "edit"),
            step(4, "a", "edit"),
        ]);
        assert_eq!(r["cases"], 2);
        assert_eq!(
            r["grounding"]["frequency_vs_full"]["switch"]["candidate"]["hits"],
            0
        );
        assert_eq!(r["matched"]["incumbent_hits"], 2);
        for k in ["linear", "bayes"] {
            assert_eq!(r[k]["hits"], 0);
            assert!((r[k]["brier"].as_f64().unwrap() - 0.8).abs() < 1e-9)
        }
    }
    #[test]
    fn withheld_rows_break_pairs_and_cannot_update_weights() -> crate::Result<()> {
        let db = super::super::isolated_store()?;
        for (t, exposed, assigned) in [
            (1, false, true),
            (2, true, true),
            (3, false, true),
            (4, false, false),
            (5, false, true),
            (6, false, true),
        ] {
            let mut e = step(t, "secret", "inspect");
            e["assigned"] = json!(assigned);
            db.execute(
                "INSERT INTO episodes VALUES(?,'codex','review','inspect','',?,?,?)",
                rusqlite::params![b"fixture", t, json!({"v3":e}).to_string(), exposed],
            )?;
        }
        let (_, data) = super::super::collect(&db, b"fixture", 10, "--replay")?;
        let r = evaluate(&data);
        assert_eq!(r["cases"], 1);
        assert!((r["linear"]["brier"].as_f64().unwrap() - 0.8).abs() < 1e-9);
        Ok(())
    }
    #[test]
    fn learns_without_returning_private_features() {
        let data = (0..120)
            .map(|i| step(i, "private-trace", ACTIONS[i as usize % N]))
            .collect::<Vec<_>>();
        let r = evaluate(&data);
        assert_eq!(r["cases"], 119);
        for k in ["linear", "bayes"] {
            assert!(n(&r[k]["hits"]) > 100)
        }
        assert!(!r.to_string().contains("private-trace"));
    }
    #[test]
    fn replay_separates_repetition_and_masks_unknown_goals() {
        let mut data = vec![
            step(1, "x", "edit"),
            step(2, "x", "edit"),
            step(3, "x", "search"),
            step(4, "x", "inspect"),
        ];
        data[0]["goal"] = json!("debug");
        data[1]["goal"] = json!("debug");
        let r = evaluate(&data);
        let v = &r["grounding"];
        assert_eq!(v["frequency_vs_full"]["repeat"]["cases"], 1);
        assert_eq!(v["frequency_vs_full"]["switch"]["cases"], 2);
        assert_eq!(v["missing_goal"], 1);
        assert_eq!(v["local_vs_joint"]["cases"], 2);
        assert_eq!(v["goal_vs_joint"]["cases"], 2);
        assert_eq!(v["automatic_promotion"], false);
        assert!(v["check_swap"]["mean_total_variation"].is_null());
        assert!(v["profile_vs_check"]["candidate"]["brier"].is_null());
    }

    #[test]
    fn swaps_require_both_prior_outcomes_and_do_not_train_on_fictions() {
        let mut data = Vec::new();
        for (i, (outcome, profile)) in [
            ("passed", "go"),
            ("failed", "node"),
            ("inconclusive", "go"),
            ("failed", "go"),
            ("passed", "go"),
            ("failed", "go"),
            ("passed", "group"),
        ]
        .iter()
        .enumerate()
        {
            let t = 2 * i as i64;
            let mut check = step(t, "stream", "check");
            check["reset"] = json!(true);
            check["goal"] = json!("verify");
            check["origin"] = json!("runner");
            check["outcome"] = json!(outcome);
            check["profile"] = json!(profile);
            data.push(check);
            data.push(step(
                t + 1,
                "stream",
                if *outcome == "passed" {
                    "inspect"
                } else {
                    "edit"
                },
            ));
        }
        let r = evaluate(&data);
        let g = &r["grounding"];
        assert_eq!(g["profile_vs_check"]["cases"], 5);
        assert_eq!(g["check_swap"]["supported"], 2);
        assert!(g["check_swap"]["mean_total_variation"].as_f64().unwrap() > 0.);
        for row in &mut data {
            row["refs"] = json!(["private-sentinel"]);
            row["preferences"] = json!([["instruction", "private-sentinel"]]);
        }
        assert_eq!(g, &evaluate(&data)["grounding"]);
        assert!(!g.to_string().contains("private-sentinel"));
    }

    #[test]
    fn compact_selection_and_blind_boundaries() {
        let mut events: Vec<_> = ["edit", "search", "inspect", "attempt"]
            .iter()
            .enumerate()
            .map(|(i, a)| {
                let mut v = step(i as i64, "stream", a);
                v["goal"] = json!("debug");
                v
            })
            .collect();
        let r = evaluate(&events);
        let g = &r["grounding"];
        assert_eq!(g["recent_vs_compact"]["cases"], 2);
        assert_eq!(g["joint_vs_compact"]["cases"], 2);
        assert_eq!(g["different_selection"]["cases"], 1);
        for field in ["reset", "blind_break"] {
            let mut split = events.clone();
            split[2][field] = json!(true);
            let report = evaluate(&split);
            assert_eq!(report["cases"], 2);
            assert_eq!(report["grounding"]["recent_vs_compact"]["cases"], 0);
        }
        events[2]["at"] = json!(40);
        assert_eq!(
            evaluate(&events)["grounding"]["recent_vs_compact"]["cases"],
            0
        );
    }

    #[test]
    fn goal_action_interaction_beats_both_single_cues_on_crossed_rules() {
        let mut events = Vec::new();
        for i in 0..120 {
            let mut start = step(
                i * 2,
                "stream",
                if i % 2 == 0 { "inspect" } else { "search" },
            );
            start["goal"] = json!(if i % 4 < 2 { "locate" } else { "debug" });
            start["reset"] = json!(true);
            events.push(start);
            events.push(step(
                i * 2 + 1,
                "stream",
                if matches!(i % 4, 0 | 3) {
                    "attempt"
                } else {
                    "edit"
                },
            ));
        }
        let r = evaluate(&events);
        for pair in ["local_vs_joint", "goal_vs_joint"] {
            let result = &r["grounding"][pair];
            assert_eq!(result["cases"], 120);
            assert!(n(&result["candidate"]["hits"]) > 105);
            assert!(
                result["candidate"]["brier"].as_f64().unwrap()
                    < result["base"]["brier"].as_f64().unwrap()
            );
        }
    }
    fn event(at: i64, stream: &str, session: &str, action: &str) -> V {
        let mut e = step(at, stream, action);
        e["session"] = json!(session);
        e["assigned"] = json!(true);
        e
    }
    #[test]
    fn held_out_sessions_cannot_select_their_own_predictor() {
        let mut data = Vec::new();
        for i in 0..10 {
            let stream = format!("private-{i}");
            let session = if i < 8 { "one" } else { "later" };
            for j in 0..10 {
                data.push(event(
                    10 * i + j,
                    &stream,
                    session,
                    if j % 2 == 0 { "inspect" } else { "edit" },
                ));
            }
        }
        let r = evaluate(&data);
        let sel = &r["intelligence"]["selection"];
        assert_eq!(r["sessions"], 2);
        assert_eq!(r["streams"], 10);
        assert_eq!(sel["independent_sessions"], 1);
        assert_eq!(sel["training_cases"], 63);
        assert_eq!(sel["excluded_tail_pairs"], 9);
        assert_eq!(sel["switches"]["cases"], 18);
        assert_eq!(sel["all"]["selected"]["hits"], 18);
        assert_eq!(sel["all"]["baselines"]["repeat"]["hits"], 0);
        assert!(!r.to_string().contains("private-"));
        for item in &mut data[80..] {
            item["session"] = json!("one");
        }
        let empty = evaluate(&data);
        assert_eq!(empty["intelligence"]["selection"]["all"]["cases"], 0);
        assert!(empty["intelligence"]["selection"]["all"]["selected"]["brier"].is_null());
    }

    #[test]
    fn runs_preserve_pairs_and_boundaries() {
        let mut data = Vec::new();
        for (i, a) in [
            "edit", "edit", "edit", "attempt", "edit", "edit", "attempt", "edit", "edit",
        ]
        .iter()
        .enumerate()
        {
            let t = if i == 8 { 100 } else { i as i64 };
            data.push(event(t, "x", "a", a));
        }
        data[5]["blind_break"] = json!(true);
        let r = evaluate(&data);
        let b = &r["intelligence"]["behavior"];
        let runs = &b["runs"];
        assert_eq!(runs["longest"], 3);
        assert_eq!(runs["events"], 9);
        assert_eq!(runs["runs"], 7);
        assert_eq!(runs["within_run_seconds"], 2);
        assert_eq!(runs["transitions"]["edit"]["edit"], 2);
        assert_eq!(runs["next_distinct"]["hits"], 2);
        assert_eq!(b["edit_to_attempt"], 2);
        assert_eq!(n(&runs["events"]) - n(&runs["runs"]), n(&r["repeat_hits"]));
    }

    #[test]
    fn only_explicit_requests_and_runner_results_are_evidence() {
        let mut data: Vec<_> = [
            "edit", "check", "inspect", "edit", "attempt", "check", "inspect", "review", "review",
        ]
        .iter()
        .enumerate()
        .map(|(i, a)| event(i as i64, "s", "c", a))
        .collect();
        for i in [1, 5] {
            data[i]["outcome"] = json!("failed");
            data[i]["profile"] = json!("go");
        }
        data[1]["origin"] = json!("runner");
        for i in [7, 8] {
            data[i]["origin"] = json!("request");
            data[i]["comparison"] = json!("small patches");
        }
        data[7]["linked"] = json!(true);
        data[7]["session"] = json!("other");
        let r = evaluate(&data);
        let a = &r["intelligence"];
        assert_eq!(a["runner"]["failed"], 1);
        assert_eq!(a["behavior"]["failure_to_investigation"], 1);
        assert_eq!(a["behavior"]["investigation_to_edit"], 1);
        assert_eq!(
            a["requests"]["request_comparisons"]["small patches"]["sessions"],
            1
        );
        assert_eq!(a["requests"]["approval"], "unmeasured");
        let mut review = event(15, "s", "c", "review");
        review["origin"] = json!("request");
        review["intent"] = json!("review");
        let edit = event(1, "s", "c", "edit");
        let pair = [edit, review];
        assert_eq!(
            evaluate(&pair)["intelligence"]["behavior"]["edit_to_review_request"],
            1
        );
        let mut gap = pair;
        gap[1]["blind_break"] = json!(true);
        assert_eq!(
            evaluate(&gap)["intelligence"]["behavior"]["edit_to_review_request"],
            0
        );
    }
    fn assistance(data: &[V], kind: &str) -> V {
        evaluate(data)["intelligence"]["assistance"][kind].take()
    }
    fn probe(i: i64, at: i64, action: &str) -> V {
        let mut e = event(at, &format!("stream-{i}"), &format!("session-{i}"), action);
        if action == "start" {
            e["origin"] = json!("request");
            e["omit"] = json!([]);
        } else if action == "edit" {
            e["tracked"] = json!(true);
            e["edits"] = json!(["0123456789abcdef0123456789abcdef"]);
        }
        e
    }
    #[test]
    fn assistance_is_frozen_before_outcomes_and_excludes_seen_sessions() {
        let mut data = vec![];
        for i in 0..40 {
            let mut edit = probe(i, 1, "edit");
            let tracked = i >= 8;
            edit["tracked"] = json!(tracked);
            data.extend([
                probe(i, 0, "start"),
                edit,
                probe(i, 2, if tracked { "attempt" } else { "inspect" }),
            ]);
        }
        let a = assistance(&data, "tracked_edit");
        assert_eq!(a["prefix"]["situation_pairs"], 20);
        assert_eq!(a["matched"], 12);
        assert_eq!(a["grounded_hits"], 12);
        assert!(a["situation_brier"].as_f64().unwrap() < a["action_brier"].as_f64().unwrap());
        for i in 28..40 {
            data[3 * i + 2]["action"] = json!("search");
        }
        let b = assistance(&data, "tracked_edit");
        assert_eq!(b["prefix"], a["prefix"]);
        assert_eq!(b["prepare"], 12);
        assert_eq!(b["false_alarms"], 12);
        for e in &mut data[84..] {
            e["session"] = json!("session-0")
        }
        assert_eq!(assistance(&data, "tracked_edit")["issued"], 0);
    }
    #[test]
    fn assistance_separates_grounding_timing_and_restored_constraints() {
        let mut data = vec![];
        for i in 0..30 {
            let mut request = probe(i, 0, "start");
            let mut inspect = probe(i, 2, "inspect");
            let mut edit = probe(i, 3, "edit");
            inspect["observed"] = json!(["0123456789abcdef0123456789abcdef"]);
            match i {
                21 => request["preferences"] = json!([["instruction", "ask_before_changes"]]),
                22 => request["omit"] = json!(["edit"]),
                23 => inspect["omit"] = json!(["edit"]),
                24 => {
                    inspect["refs"] = inspect["observed"].take();
                } // Future edit supplies no earlier evidence.
                25 => edit["at"] = json!(2),
                26 => edit["at"] = json!(33),
                27 => edit["at"] = json!(32),
                28 => {
                    request["preferences"] = json!([
                        ["instruction", "local_only"],
                        ["instruction", "minimal_dependencies"]
                    ])
                }
                29 => edit["at"] = json!(303),
                _ => {}
            }
            data.extend([request, probe(i, 1, "search"), inspect, edit]);
        }
        let a = assistance(&data, "search_then_inspect");
        assert_eq!(a["issued"], 9);
        assert_eq!(a["unresolved"], 1);
        assert_eq!(a["wait"], 3);
        assert_eq!(a["missed"], 3);
        assert_eq!(a["gather"], 1);
        assert_eq!(a["prepare"], 4);
        assert_eq!(a["need_hits"], 5);
        assert_eq!(a["timely_hits"], 3);
        assert_eq!(a["grounded_hits"], 2);
        assert_eq!(
            a["simulated_handoff"],
            json!({"missing_request":0,"restricted":3,"restored":3,"blocked":3,"plan_changed":2})
        );
    }
    #[test]
    fn assistance_breaks_on_missing_or_untrusted_continuity() {
        let mut data = vec![];
        for i in 0..40 {
            let mut request = probe(i, 0, "start");
            let mut edit = probe(i, 1, "edit");
            let mut next = probe(i, 2, "attempt");
            match i {
                28 => request["linked"] = json!(true),
                29 => edit["reset"] = json!(true),
                30 => edit["blind_break"] = json!(true),
                31 => edit["resumed"] = json!(true),
                32 => request["at"] = json!(2),
                33 => request["at"] = json!(-300),
                34 => request["session"] = json!("other"),
                35 => next["at"] = json!(0),
                36 => next["blind_break"] = json!(true),
                37 => next["linked"] = json!(true),
                38 => request["preferences"] = json!([["correction", "verify_late"]]),
                39 => request["omit"] = json!(["check", "verify"]),
                _ => {}
            }
            data.extend([request, edit, next]);
        }
        let a = assistance(&data, "tracked_edit");
        assert_eq!(a["unresolved"], 3);
        assert_eq!(a["simulated_handoff"]["missing_request"], 7);
        assert_eq!(a["simulated_handoff"]["plan_changed"], 2);
        assert_eq!(a["wait"], 9);
    }
    #[test]
    fn assistance_requires_runner_provenance_and_support() {
        let mut data = vec![];
        for i in 0..10 {
            let mut check = probe(i, 1, "check");
            check["origin"] = json!("runner");
            check["profile"] = json!("node");
            check["outcome"] = json!("failed");
            if i == 7 {
                check["profile"] = json!("other")
            }
            if i == 8 {
                check["origin"] = json!("tool")
            }
            data.extend([probe(i, 0, "start"), check, probe(i, 2, "inspect")]);
        }
        let a = assistance(&data, "runner_failure");
        assert_eq!(a["issued"], 1);
        assert_eq!(a["wait"], 1);
        assert_eq!(a["matched"], 0);
        assert!(a["situation_brier"].is_null());
    }
}
