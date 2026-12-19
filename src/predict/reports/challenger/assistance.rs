//! Frozen, blind assistance replay. Nothing here issues actions or grants authority.
mod signals;
#[cfg(test)]
mod tests;
use super::{Map, V, json, n, s};
use crate::predict::reports::{list, profile, rate};

const WINDOW: i64 = 300;
const SUPPORT: usize = 20;

fn has_reference(items: &V) -> bool {
    list(items)
        .iter()
        .any(|v| s(v).len() == 32 && s(v).bytes().all(|b| b.is_ascii_hexdigit()))
}

#[derive(Clone, Copy)]
enum Situation {
    Verify,
    Investigate,
    Edit,
}
impl Situation {
    const ALL: [Self; 3] = [Self::Verify, Self::Investigate, Self::Edit];
    fn name(self) -> &'static str {
        match self {
            Self::Verify => "tracked_edit",
            Self::Investigate => "runner_failure",
            Self::Edit => "search_then_inspect",
        }
    }
    fn matches(self, action: &str) -> bool {
        match self {
            Self::Verify => matches!(action, "attempt" | "check"),
            Self::Investigate => matches!(action, "search" | "inspect"),
            Self::Edit => action == "edit",
        }
    }
}

// A simulated recipient sees its own restrictions plus the original request.
// Absence of a label never implies permission. Keep no prompt, path or agent text.
#[derive(Default, Clone, Copy)]
struct Limits(u8);
impl Limits {
    const NO_EDIT: u8 = 1;
    const NO_CHECK: u8 = 2;
    const ASK: u8 = 4;
    const LOCAL: u8 = 8;
    const LATE: u8 = 16;
    const NO_DEPS: u8 = 32;

    fn observed(e: &V) -> Self {
        let mut bits = 0;
        for k in list(&e["omit"]) {
            bits |= match s(k) {
                "edit" => Self::NO_EDIT,
                "check" | "verify" => Self::NO_CHECK,
                _ => 0,
            };
        }
        if e["origin"] == "request" && e["linked"] != true {
            for p in list(&e["preferences"]) {
                if !matches!(s(&p[0]), "instruction" | "correction") {
                    continue;
                }
                bits |= match s(&p[1]) {
                    "read_only" => Self::NO_EDIT,
                    "local_only" => Self::LOCAL,
                    "ask_before_changes" => Self::ASK,
                    "verify_late" => Self::LATE,
                    "minimal_dependencies" => Self::NO_DEPS,
                    _ => 0,
                };
            }
        }
        Self(bits)
    }
    fn excludes(self, kind: Situation) -> bool {
        self.0
            & match kind {
                Situation::Verify => Self::NO_CHECK | Self::LATE,
                Situation::Edit => Self::NO_EDIT | Self::ASK,
                Situation::Investigate => 0,
            }
            != 0
    }
}

#[derive(Default)]
struct Counts {
    pairs: usize,
    hits: usize,
}
impl Counts {
    fn add(&mut self, hit: bool) {
        self.pairs += 1;
        self.hits += usize::from(hit);
    }
    fn probability(&self) -> f64 {
        (self.hits + 1) as f64 / (self.pairs + 2) as f64
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Plan {
    Wait,
    Gather,
    Prepare,
}
struct Pending {
    kind: Situation,
    specific: bool,
    plan: Plan,
    eligible: bool,
}
#[derive(Default)]
struct Metric {
    base: Counts,
    useful: Counts,
    specific: Counts,
    issued: usize,
    resolved: usize,
    matched: usize,
    loss: [f64; 2],
    wait: usize,
    gather: usize,
    prepare: usize,
    missed: usize,
    hits: usize,
    timely: usize,
    grounded: usize,
    restricted: usize,
    restored: usize,
    blocked: usize,
    changed: usize,
    unknown_request: usize,
}
impl Metric {
    fn freeze(
        &mut self,
        kind: Situation,
        grounded: bool,
        original: Option<Limits>,
        recipient: Limits,
    ) -> Plan {
        self.issued += 1;
        let Some(original) = original else {
            self.unknown_request += 1;
            return Plan::Wait;
        };
        let combined = Limits(original.0 | recipient.0);
        self.restricted += usize::from(original.0 != 0);
        self.restored += usize::from(combined.0 != recipient.0);
        let likely = self.specific.pairs >= SUPPORT && self.specific.probability() > 0.5;
        if combined.excludes(kind) {
            self.blocked += 1;
            self.changed += usize::from(likely && !recipient.excludes(kind));
            Plan::Wait
        } else if !likely {
            Plan::Wait
        } else if grounded {
            Plan::Prepare
        } else {
            Plan::Gather
        }
    }
    fn resolve(&mut self, p: Pending, train: bool, action: &str, dt: i64) {
        let hit = p.kind.matches(action);
        if train {
            self.base.add(hit);
            if p.specific {
                self.specific.add(hit);
                if p.eligible {
                    self.useful.add(hit && (1..=30).contains(&dt))
                }
            }
            return;
        }
        if !p.specific {
            return;
        }
        self.resolved += 1;
        if self.specific.pairs >= SUPPORT {
            self.matched += 1;
            for (loss, c) in self.loss.iter_mut().zip([&self.base, &self.specific]) {
                *loss += (c.probability() - f64::from(hit)).powi(2);
            }
        }
        match p.plan {
            Plan::Wait => {
                self.wait += 1;
                self.missed += usize::from(hit);
                return;
            }
            Plan::Gather => self.gather += 1,
            Plan::Prepare => self.prepare += 1,
        }
        if hit {
            self.hits += 1;
            if (1..=30).contains(&dt) {
                self.timely += 1;
                self.grounded += usize::from(p.plan == Plan::Prepare);
            }
        }
    }
    fn report(&self) -> V {
        let mean = |x: f64| (self.matched > 0).then(|| x / self.matched as f64);
        let proposed = self.prepare + self.gather;
        // The reduced policy can only withhold. Freeze it on the same prefix
        // as the original policy, using the research loss of two per bad call.
        let shrink = self.useful.pairs >= SUPPORT && 3 * self.useful.hits <= 2 * self.useful.pairs;
        let lost = if shrink { self.timely } else { 0 };
        let removed = if shrink { proposed - self.timely } else { 0 };
        json!({
            "prefix":{"action_pairs":self.base.pairs,"situation_pairs":self.specific.pairs,
                "situation_hits":self.specific.hits,"action_hits":self.base.hits},
            "matched":self.matched,"action_brier":mean(self.loss[0]),"situation_brier":mean(self.loss[1]),
            "issued":self.issued,"unresolved":self.issued-self.resolved,"resolved":self.resolved,
            "wait":self.wait,"gather":self.gather,"prepare":self.prepare,"coverage":rate(proposed,self.resolved),
            "need_hits":self.hits,"timely_hits":self.timely,"grounded_hits":self.grounded,
            "false_alarms":proposed-self.hits,"missed":self.missed,
            "reduction":{"prefix_eligible":self.useful.pairs,"prefix_timely":self.useful.hits,
              "simulate_withholding":shrink,"withheld":lost+removed,"timely_lost":lost,
              "incorrect_or_mistimed_removed":removed,"net_delta":2*removed as i64-lost as i64},
            "simulated_handoff":{"missing_request":self.unknown_request,"restricted":self.restricted,
                "restored":self.restored,"blocked":self.blocked,"plan_changed":self.changed}
        })
    }
}

struct Stream<'a> {
    session: &'a str,
    trail: signals::Trail<'a>,
    at: i64,
    search: bool,
    request: Option<(i64, Limits)>,
    pending: Option<Pending>,
}
#[derive(Default)]
pub(super) struct Replay<'a> {
    streams: Map<&'a str, Stream<'a>>,
    signals: signals::Signals,
    metrics: [Metric; Situation::ALL.len()],
}
impl<'a> Replay<'a> {
    pub(super) fn record(&mut self, e: &'a V, train: bool) {
        let sid = s(&e["sid"]);
        let session = s(&e["session"]);
        let at = n(&e["at"]);
        let prior = self.streams.remove(sid).filter(|p| {
            p.session == session
                && e["blind_break"] != true
                && (0..=1800).contains(&at.saturating_sub(p.at))
        });
        if sid.is_empty() || session.is_empty() || e["linked"] == true || e["assigned"] != true {
            return;
        }
        let action = s(&e["action"]);
        let mut stream = Stream {
            session,
            trail: signals::Trail::default(),
            at,
            search: false,
            request: None,
            pending: None,
        };
        if e["origin"] == "request" {
            if let Some(p) = prior {
                self.signals.follow(&p.trail, e, train)
            }
            if e["action"] != "correction" {
                stream.trail = signals::Trail::start(e)
            }
            stream.request = Some((at, Limits::observed(e)));
            self.streams.insert(sid, stream);
            return;
        }
        if !matches!(s(&e["origin"]), "runner" | "tool")
            || super::Action::parse(&e["action"]).is_none()
        {
            return;
        }
        let mut searched = false;
        if let Some(p) = prior.filter(|p| {
            e["reset"] != true && e["resumed"] != true && at.saturating_sub(p.at) <= WINDOW
        }) {
            stream.trail = p.trail;
            searched = p.search;
            stream.request = p
                .request
                .filter(|(t, _)| (0..=WINDOW).contains(&at.saturating_sub(*t)));
            if let Some(q) = p.pending {
                self.metrics[q.kind as usize].resolve(q, train, action, at - p.at);
            }
        }
        self.signals.step(&mut stream.trail, e, train);
        stream.search = action == "search";
        let candidate = match action {
            "edit" => Some((
                Situation::Verify,
                e["tracked"] == true,
                has_reference(&e["edits"]),
            )),
            "check" => Some((
                Situation::Investigate,
                e["origin"] == "runner" && profile(&e["profile"]) && e["outcome"] == "failed",
                true,
            )),
            "inspect" => Some((Situation::Edit, searched, has_reference(&e["observed"]))),
            _ => None,
        };
        if let Some((kind, specific, grounded)) = candidate {
            let recipient = Limits::observed(e);
            let eligible = stream
                .request
                .is_some_and(|(_, l)| !Limits(l.0 | recipient.0).excludes(kind));
            let plan = if !train && specific {
                self.metrics[kind as usize].freeze(
                    kind,
                    grounded,
                    stream.request.map(|(_, l)| l),
                    recipient,
                )
            } else {
                Plan::Wait
            };
            stream.pending = Some(Pending {
                kind,
                specific,
                plan,
                eligible,
            });
        }
        self.streams.insert(sid, stream);
    }
    pub(super) fn report(&self) -> V {
        let mut out = json!({"shadow":true,"support_floor":SUPPORT,"window_seconds":WINDOW,
            "signals":self.signals.report(),"target":"next_action_family","intervention_value":"unmeasured"});
        for k in Situation::ALL {
            out[k.name()] = self.metrics[k as usize].report()
        }
        out
    }
}
