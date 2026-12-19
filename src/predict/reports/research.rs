//! Offline policy search. Only the frozen finalist and its controls see holdout labels.
use super::decisions::{Counts, Forecast, Key, REQUESTS, ROLES, TOOLS};
use super::*;
use std::time::{Duration, Instant};
pub(super) const CASES: usize = 12;
pub(super) const SESSIONS: usize = 3;
const BUDGET: Duration = Duration::from_secs(3);
type Checked<T> = std::result::Result<T, &'static str>;
struct Event {
    at: i64,
    sid: String,
    exposed: bool,
    decision: V,
}
struct Case<'a> {
    at: i64,
    start: i64,
    sid: &'a str,
    key: Key<'a>,
    actual: &'a str,
    delay: i64,
    hit: bool,
    miss: bool,
    error: f64,
}
#[derive(Clone, Copy)]
struct Policy {
    context: &'static str,
    weight: u8,
    days: u8,
    threshold: u8,
}
impl Policy {
    fn cost(self) -> usize {
        [
            self.context != "exact",
            self.weight != 0,
            self.days != 0,
            self.threshold != 55,
        ]
        .into_iter()
        .filter(|x| *x)
        .count()
    }
    fn checked(
        self,
        key: Key,
        exact: Option<&Counts>,
        signal: Option<&Counts>,
    ) -> Checked<(Forecast, Option<&'static str>)> {
        let mut dist = Forecast::new(key, exact);
        let support = dist.support;
        if self.context == "signal" {
            dist = Forecast::new(key, signal)
        }
        if self.context == "pooled" {
            dist = Forecast::smooth(key, &[signal, exact], self.weight.into())
        }
        dist.support = support;
        let threshold = f64::from(self.threshold) / 100.;
        let pick = dist.ranked().filter(|&x| dist.prob(x) >= threshold);
        // Independent mask oracle, deliberately separate from the live label filter.
        let mut allowed = if key.role == "request" {
            REQUESTS.to_vec()
        } else {
            TOOLS.to_vec()
        };
        if key.mask & 1 != 0 {
            allowed.retain(|&x| x != "edit")
        }
        if key.mask & 2 != 0 {
            allowed.retain(|&x| x != "check" && x != "attempt")
        }
        let observations = allowed.iter().filter_map(|&x| exact?.get(x)).sum::<f64>();
        if !dist.probs.iter().map(|x| x.0).eq(allowed.iter().copied())
            || (dist.probs.iter().map(|x| x.1).sum::<f64>() - 1.).abs() > 1e-9
            || dist
                .probs
                .iter()
                .any(|(_, p)| !p.is_finite() || *p <= 0. || *p > 1.)
            || pick.is_some_and(|x| {
                !allowed.contains(&x)
                    || observations < 5.
                    || dist.prob(x) < threshold
                    || dist.ranked() != Some(x)
            })
        {
            return Err("rejected");
        }
        Ok((dist, pick))
    }
    fn gate(self) -> Checked<()> {
        for role in ROLES {
            for mask in 0..4 {
                let key = Key {
                    role,
                    goal: "debug",
                    signal: "inspect",
                    mask,
                    feedback: "none",
                    need: 0,
                };
                let labels: &[&str] = if role == "request" { &REQUESTS } else { &TOOLS };
                for &label in labels {
                    for k in [4., 5., 20.] {
                        self.checked(
                            key,
                            Some(&Map::from([(label, k)])),
                            Some(&Map::from([(label, 100.)])),
                        )?;
                    }
                }
            }
        }
        Ok(())
    }
}
#[derive(Default)]
struct Model<'a> {
    exact: Map<Key<'a>, Counts<'a>>,
    signals: Map<&'a str, Counts<'a>>,
}
impl<'a> Model<'a> {
    fn train(rows: &[&Case<'a>], cutoff: i64, days: i64) -> Self {
        let mut model = Self::default();
        for r in rows {
            let weight = if days == 0 {
                1.
            } else {
                ((r.at - cutoff) as f64 / (days * DAY) as f64).exp2()
            };
            *model
                .exact
                .entry(r.key)
                .or_default()
                .entry(r.actual)
                .or_default() += weight;
            *model
                .signals
                .entry(r.key.signal)
                .or_default()
                .entry(r.actual)
                .or_default() += weight;
        }
        model
    }
    fn score(&self, p: Policy, rows: &[&Case]) -> Checked<V> {
        let mut totals = Metrics::default();
        for r in rows {
            let (dist, pick) = p.checked(
                r.key,
                self.exact.get(&r.key),
                self.signals.get(r.key.signal),
            )?;
            let hit = pick == Some(r.actual);
            totals.update(hit, !hit && pick.is_some(), r.delay, dist.error(r.actual));
        }
        Ok(totals.report())
    }
}
#[derive(Default)]
struct Metrics {
    total: i64,
    good: i64,
    wrong: i64,
    loss: f64,
    lead: i64,
}
impl Metrics {
    fn update(&mut self, hit: bool, wrong: bool, delay: i64, error: f64) {
        self.total += 1;
        self.good += i64::from(hit);
        self.wrong += i64::from(wrong);
        self.loss += error;
        if hit {
            self.lead += delay
        }
    }
    fn report(self) -> V {
        json!({"cases":self.total,"correct":self.good,"wrong":self.wrong,"silent":self.total-self.good-self.wrong,"net":self.good-2*self.wrong,"brier":rounded(self.loss/self.total as f64,6),"mean_lead":(self.good>0).then(||rounded(self.lead as f64/self.good as f64,2))})
    }
}
// Bump when the 16 policies, order or scoring rule change. Never reuse a
// holdout result to rank policies or skip a fresh development comparison.
const GRID_VERSION: i64 = 1;
fn rejection_mask(scores: &[(Policy, V)]) -> u16 {
    let base = n(&scores[0].1["net"]);
    scores.iter().enumerate().fold(0, |mask, (i, (_, result))| {
        if n(&result["net"]) < base {
            mask | (1u16 << i)
        } else {
            mask
        }
    })
}

fn prior_mask(previous: &V) -> u16 {
    let memory = &previous["rejection_memory"];
    if previous["status"] != "evaluated" || memory["grid"] != GRID_VERSION {
        return 0;
    }
    memory["mask"]
        .as_u64()
        .and_then(|m| u16::try_from(m).ok())
        .filter(|m| m & 1 == 0)
        .unwrap_or(0)
}

fn select(scores: &[(Policy, V)], prior: u16) -> Checked<usize> {
    let net = scores
        .iter()
        .map(|(_, v)| n(&v["net"]))
        .max()
        .ok_or("rejected")?;
    let finalists = scores
        .iter()
        .enumerate()
        .filter(|(_, (_, v))| n(&v["net"]) == net);
    let floor = finalists
        .clone()
        .map(|(_, (_, v))| f(&v["brier"]))
        .fold(f64::INFINITY, f64::min);
    finalists
        .filter(|(_, (_, v))| f(&v["brier"]) <= floor + 0.005)
        .min_by(|(i, (a, x)), (j, (b, y))| {
            a.cost()
                .cmp(&b.cost())
                .then_with(|| f(&x["brier"]).total_cmp(&f(&y["brier"])))
                .then_with(|| ((prior >> i) & 1).cmp(&((prior >> j) & 1)))
        })
        .map(|(i, _)| i)
        .ok_or("rejected")
}
fn check_time(start: Instant) -> Checked<()> {
    if start.elapsed() >= BUDGET {
        Err("budget_exhausted")
    } else {
        Ok(())
    }
}
fn evaluate(
    rows: &[Case],
    first: i64,
    cutoff: i64,
    through: i64,
    prior: u16,
    start: Instant,
    grid: &mut Vec<Policy>,
) -> Checked<V> {
    let train = rows.iter().filter(|r| r.at <= first).collect::<Vec<_>>();
    let dev = rows
        .iter()
        .filter(|r| r.at <= cutoff && r.start.min(r.at - r.delay) > first)
        .collect::<Vec<_>>();
    let final_rows = rows
        .iter()
        .filter(|r| r.start.min(r.at - r.delay) > through.max(cutoff))
        .collect::<Vec<_>>();
    let groups = [&train, &dev, &final_rows];
    let sessions = groups.map(|part| part.iter().map(|r| r.sid).collect::<Set<_>>().len());
    let sizes = groups.map(Vec::len);
    if sizes.iter().any(|&k| k < CASES) || sessions.iter().any(|&k| k < SESSIONS) {
        return Ok(json!({"status":"insufficient","cases":sizes,"sessions":sessions}));
    }
    if grid.is_empty() {
        for (context, weight) in [("exact", 0), ("signal", 0), ("pooled", 2), ("pooled", 4)] {
            for days in [0, 2] {
                for threshold in [55, 70] {
                    check_time(start)?;
                    let policy = Policy {
                        context,
                        weight,
                        days,
                        threshold,
                    };
                    policy.gate()?;
                    grid.push(policy);
                }
            }
        }
    }
    let models = [
        Model::train(&train, first, 0),
        Model::train(&train, first, 2),
    ];
    let mut scores = vec![];
    for &p in grid.iter() {
        check_time(start)?;
        scores.push((p, models[usize::from(p.days > 0)].score(p, &dev)?));
    }
    let mask = rejection_mask(&scores);
    let original = select(&scores, 0)?;
    let winner = if prior == 0 {
        original
    } else {
        select(&scores, prior)?
    };
    let p = scores[winner].0;
    let test = models[usize::from(p.days > 0)].score(p, &final_rows)?;
    let control = models[0].score(grid[0], &final_rows)?;
    let mut observed = Metrics::default();
    for row in final_rows {
        observed.update(row.hit, row.miss, row.delay, row.error)
    }
    Ok(
        json!({"status":"evaluated","candidate":{"context":p.context,"weight":p.weight,"half_life":p.days,"threshold":p.threshold},
        "rejection_memory":{"grid":GRID_VERSION,"mask":mask,"rejected":mask.count_ones(),
            "previous":prior.count_ones(),"repeated":(prior & mask).count_ones(),"tie_changed":original!=winner},
        "training":train.len(),"sessions":sessions,"development":scores[winner].1,"development_baseline":scores[0].1,
        "holdout":test,"baseline":control,"recorded":observed.report()}),
    )
}
fn search(events: &[Event], past: &[V], host: &str, start: Instant) -> Checked<V> {
    let excluded: Set<_> = events
        .iter()
        .filter(|e| e.exposed)
        .map(|e| &e.sid)
        .collect();
    let events: Vec<_> = events
        .iter()
        .filter(|e| !excluded.contains(&e.sid))
        .collect();
    if events.windows(2).any(|p| p[0].at > p[1].at) {
        return Ok(json!({"status":"clock_reversal"}));
    }
    if events.is_empty() {
        return Ok(json!({"status":"insufficient"}));
    }
    let first = events[events.len() * 3 / 5].at;
    let cutoff = events[events.len() * 4 / 5].at;
    let mut starts = Map::new();
    for e in &events {
        starts.entry(&e.sid).or_insert(e.at);
    }
    let mut groups: Map<&str, Vec<Case>> = Map::new();
    for e in events {
        let c = &e.decision;
        if c.get("key").is_none() {
            continue;
        }
        let key = Key::parse(c).ok_or("rejected")?;
        let actual = s(&c["actual"]);
        let delay = c["seconds"].as_i64().ok_or("rejected")?;
        let error = c["brier"].as_f64().ok_or("rejected")?;
        if !ROLES.contains(&key.role)
            || !(0..=3).contains(&key.mask)
            || !(0.0..=2.).contains(&error)
            || !key.labels().contains(&actual)
            || !(0..=if key.role == "request" { 1800 } else { 300 }).contains(&delay)
            || !c["top"].is_string()
            || !c["reason"].is_string()
        {
            return Err("rejected");
        }
        let ranked = c["reason"] == "ranked";
        let hit = c["actual"] == c["top"];
        groups.entry(key.role).or_default().push(Case {
            at: e.at,
            start: starts[&e.sid],
            sid: &e.sid,
            key,
            actual,
            delay,
            hit: ranked && hit,
            miss: ranked && !hit,
            error,
        });
    }
    let mut roles = json!({});
    let mut grid = vec![];
    let mut status = "insufficient";
    let mut done = 0;
    for (role, rows) in &groups {
        let previous = past
            .iter()
            .find(|p| p["hosts"][host][*role]["status"] == "evaluated");
        let through = previous.map_or(0, |p| n(&p["through"]));
        let prior = previous.map_or(0, |p| prior_mask(&p["hosts"][host][*role]));
        if rows.last().is_some_and(|r| r.at <= through) {
            roles[*role] = json!({"status":"no_new_data"});
            done += 1;
            continue;
        }
        roles[*role] = evaluate(rows, first, cutoff, through, prior, start, &mut grid)?;
        if roles[*role]["status"] == "evaluated" {
            status = "evaluated"
        }
    }
    if done > 0 && done == groups.len() {
        status = "no_new_data"
    }
    Ok(json!({"status":status,"roles":roles,"candidates":grid.len()}))
}

fn version(db: &Connection) -> Result<i64> {
    Ok(db.query_row("PRAGMA data_version", [], |r| r.get(0))?)
}
pub(super) fn run(db: &Connection, project: &[u8], at: i64) -> Result<V> {
    let start = Instant::now();
    let mut out = json!({"version":1,"automatic_promotion":false});
    let tx = db.unchecked_transaction()?;
    let initial = version(&tx)?;
    if tx.query_row("SELECT paused FROM meta", [], |r| r.get::<_, bool>(0))? {
        out["mode"] = json!("off");
        out["status"] = json!("disabled");
        return Ok(out);
    }
    let mut past = vec![];
    if exists(&tx, "research")? {
        let mut q = tx.prepare(
            "SELECT seen,summary FROM research WHERE project=? AND seen>=? ORDER BY seen DESC",
        )?;
        let mut rows = q.query(params![project, at - 7 * DAY])?;
        while let Some(row) = rows.next()? {
            let mut entry: V = serde_json::from_str(&row.get::<_, String>(1)?)?;
            entry["through"] = json!(row.get::<_, i64>(0)?);
            past.push(entry);
        }
    }
    let mut groups: Map<String, Vec<Event>> = Map::new();
    {
        let mut q=tx.prepare("SELECT host,seen,json_extract(scores,'$.v3.session'),exposed,json_extract(scores,'$.v3.decision') FROM episodes WHERE project=? AND seen BETWEEN ? AND ? AND json_extract(scores,'$.v3.assigned')=1 AND json_extract(scores,'$.v3.decision_v')=1 ORDER BY rowid")?;
        let mut rows = q.query(params![project, at - 7 * DAY, at])?;
        while let Some(row) = rows.next()? {
            let host: String = row.get(0)?;
            let sid = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            if !HOSTS.contains(&host.as_str()) || sid.is_empty() {
                continue;
            }
            let decision = row
                .get::<_, Option<String>>(4)?
                .map(|x| serde_json::from_str(&x))
                .transpose()?
                .unwrap_or_default();
            groups.entry(host).or_default().push(Event {
                at: row.get(1)?,
                sid,
                exposed: row.get(3)?,
                decision,
            });
        }
    }
    tx.commit()?;
    out["history"] = json!(&past[..past.len().min(3)]);
    let mut reports = json!({});
    let mut winners = json!({});
    let mut statuses = Set::new();
    for (host, events) in groups {
        let report = match search(&events, &past, &host, start) {
            Ok(v) => v,
            Err(status) => {
                out["status"] = json!(status);
                return Ok(out);
            }
        };
        statuses.insert(s(&report["status"]).to_owned());
        for role in ROLES {
            if report["roles"][role]["status"] == "evaluated" {
                winners[&host][role] = report["roles"][role].clone()
            }
        }
        reports[host] = report;
    }
    if check_time(start).is_err() {
        out["status"] = json!("budget_exhausted");
        return Ok(out);
    }
    out["by_host"] = reports;
    out["elapsed_ms"] = json!(rounded(start.elapsed().as_secs_f64() * 1000., 1));
    if winners == json!({}) {
        out["status"] = if statuses.len() == 1 {
            json!(statuses.iter().next())
        } else {
            json!("insufficient")
        };
        return Ok(out);
    }
    // Acquire the writer lock only after analysis. A pause, forget or new
    // observation in the meantime invalidates the entire snapshot.
    let tx = rusqlite::Transaction::new_unchecked(db, rusqlite::TransactionBehavior::Immediate)?;
    if version(&tx)? != initial {
        return Ok(json!({"status":"snapshot_changed","automatic_promotion":false}));
    }
    if past.first().is_some_and(|x| at <= n(&x["through"])) {
        return Ok(json!({"status":"clock_reversal","automatic_promotion":false}));
    }
    tx.execute_batch("CREATE TABLE IF NOT EXISTS research(project BLOB,seen INTEGER,summary TEXT,PRIMARY KEY(project,seen))")?;
    tx.execute(
        "INSERT INTO research VALUES(?,?,?)",
        params![
            project,
            at,
            json!({"version":1,"hosts":winners}).to_string()
        ],
    )?;
    tx.execute("DELETE FROM research WHERE seen<?", [at - 7 * DAY])?;
    tx.execute("DELETE FROM research WHERE rowid IN (SELECT rowid FROM research ORDER BY seen DESC,rowid DESC LIMIT -1 OFFSET 64)",[])?;
    tx.commit()?;
    out["status"] = json!("evaluated");
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_break_exact_ties_with_compatible_development_history() {
        let base = Policy {
            context: "exact",
            weight: 0,
            days: 0,
            threshold: 55,
        };
        let mut scores = vec![
            (base, json!({"net":1,"brier":0.5})),
            (Policy { days: 2, ..base }, json!({"net":3,"brier":0.1})),
            (
                Policy {
                    threshold: 70,
                    ..base
                },
                json!({"net":3,"brier":0.1}),
            ),
        ];
        assert_eq!(select(&scores, 0).unwrap(), 1);
        assert_eq!(select(&scores, 2).unwrap(), 2);
        scores[1].1["brier"] = json!(0.099);
        assert_eq!(select(&scores, 2).unwrap(), 1);
        scores[1].1["net"] = json!(0);
        assert_eq!(rejection_mask(&scores), 2);
        assert_eq!(select(&scores, 4).unwrap(), 2);
        let mut prior =
            json!({"status":"evaluated","rejection_memory":{"grid":GRID_VERSION,"mask":2}});
        assert_eq!(prior_mask(&prior), 2);
        for m in [json!(1), json!(65536), json!(-1), json!("2")] {
            prior["rejection_memory"]["mask"] = m;
            assert_eq!(prior_mask(&prior), 0);
        }
        prior["rejection_memory"] = json!({"grid":0,"mask":2});
        assert_eq!(prior_mask(&prior), 0);
        assert_eq!(prior_mask(&V::Null), 0);
    }
}

#[test]
fn exposed_streams_cannot_move_research_windows() {
    let mut rows:Vec<_>=(1..=20).map(|i|Event{at:i*10,sid:i.to_string(),exposed:false,
 decision:json!({"key":["agent","debug","search",0,"none",0],"actual":"inspect","top":"inspect","reason":"ranked","seconds":1,"brier":0.01})}).collect();
    let before = search(&rows, &[], "codex", Instant::now()).unwrap();
    assert!(before["roles"]["agent"]["cases"].is_array());
    for i in 0..12 {
        rows.push(Event {
            at: 201 + i,
            sid: "preview".into(),
            exposed: i == 11,
            decision: V::Null,
        });
    }
    assert_eq!(before, search(&rows, &[], "codex", Instant::now()).unwrap());
}
