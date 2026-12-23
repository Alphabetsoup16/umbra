//! Bounded declaration, documentation and dependency discovery for shadow evaluation only.
use super::*;
use navigation::Terms;
use std::collections::BTreeMap;
use std::fmt::Write as _;

fn linked(path: &str, src: &str, other: &str, target: &str, helper: &str) -> bool {
    let a = Path::new(path);
    let b = Path::new(target);
    if a.parent() != b.parent() || a.extension() != b.extension() {
        return false;
    }
    let Some(stem) = b.file_stem().and_then(|x| x.to_str()) else {
        return false;
    };
    // Require a simple binding in the header. Never infer an import
    // from a comment, an alias or an unrelated directory.
    let Some(header) = src.trim_start().lines().next() else {
        return false;
    };
    if path.ends_with(".go") {
        return header.starts_with("package ") && other.trim_start().lines().next() == Some(header);
    }
    if path.ends_with(".rs") {
        return a.parent() == Some(Path::new(""))
            && header.trim() == format!("use crate::{stem}::{helper};");
    }
    let Some(cap) = pattern!(r#"^import\s+\{\s*(\w+)\s*\}\s+from\s+['"]\./([\w-]+)\.ts['"];?\s*$"#)
        .captures(header)
    else {
        return false;
    };
    &cap[1] == helper && &cap[2] == stem
}

// Score independent targets, never break ties by source order.
fn strongest<T: Eq>(items: impl Iterator<Item = (usize, T)>) -> Option<T> {
    let mut best = 1;
    let mut winner = None;
    for (score, target) in items {
        if score > best {
            best = score;
            winner = Some(target);
        } else if score == best && winner.as_ref() != Some(&target) {
            winner = None;
        }
    }
    winner
}

fn hits(text: &str, terms: &Terms) -> Terms {
    let mut words = navigation::words(text);
    words.retain(|word| word.len() >= 3 && terms.contains(word));
    words
}

// A nearby description can translate user vocabulary, but never nominate
// a function on its own. Ignore unrelated comments and executable strings.
fn rank(
    name: &str,
    signature: &str,
    doc: &str,
    path: &Terms,
    terms: &Terms,
    neighbors: impl FnOnce() -> Terms,
) -> usize {
    let mut anchors = hits(name, terms);
    let names = anchors.len();
    // Type names and language keywords are not task evidence.
    if let Some(args) = parameters(signature) {
        for arg in args {
            anchors.extend(hits(arg, terms));
        }
    }
    if anchors.is_empty() {
        return 0;
    }
    anchors.extend(path.iter().cloned());
    let description = hits(doc, terms);
    let unique = anchors.union(&description).count();
    if names >= 2 || (unique >= 3 && description.len() >= 2) {
        return 3 * names + unique.min(5);
    }
    // A masked free call supplies an independent vocabulary bridge.
    // Never treat names in literals, comments or member calls as edges.
    if names > 0 && anchors.len() >= 2 && neighbors().difference(&anchors).next().is_some() {
        2 + names
    } else {
        0
    }
}

fn parameters(signature: &str) -> Option<impl Iterator<Item = &str>> {
    let args = signature.split_once('(')?.1.split_once(')')?.0;
    if args.contains(['=', '{', '[', '(']) {
        return None;
    }
    Some(args.split(',').filter_map(|arg| {
        arg.trim()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
            .next()
    }))
}

// Reject unknown data dependencies even if every free call resolved.
fn inputs_known(signature: &str, expr: &str) -> bool {
    let Some(args) = parameters(signature) else {
        return false;
    };
    if expr.contains(['.', '$', '!'])
        || expr.contains("::")
        || (expr.contains(':')
            && (!signature.starts_with("export function ") && !signature.starts_with("function ")
                || expr.matches('?').count() != expr.matches(':').count()))
    {
        return false;
    }
    let parameters = args.collect::<Vec<_>>();
    pattern!(r"\b[A-Za-z_]\w*").find_iter(expr).all(|token| {
        let name = token.as_str();
        if matches!(name, "return" | "if" | "else" | "true" | "false") {
            return true;
        }
        let call = expr[token.end()..].trim_start().starts_with('(');
        parameters.contains(&name) != call
    })
}

fn test_source(path: &str) -> bool {
    path.ends_with("_test.go")
        || path.ends_with(".test.ts")
        || path.ends_with(".spec.ts")
        || path
            .split('/')
            .any(|part| matches!(part, "tests" | "__tests__"))
}

#[cfg(test)]
fn pick<'a>(files: &'a BTreeMap<&'a str, String>, prompt: &str) -> Option<Vec<&'a str>> {
    resolve(files, prompt).map(|resolved| resolved.paths)
}

struct Resolution<'a> {
    paths: Vec<&'a str>,
    chain: Chain<'a>,
    index: BTreeMap<&'a str, navigation::Functions<'a>>,
}
fn resolve<'a>(files: &'a BTreeMap<&'a str, String>, prompt: &str) -> Option<Resolution<'a>> {
    let terms = navigation::words(prompt);
    let mut index = BTreeMap::new();
    let mut scores = Vec::new();
    let mut scanned = 0;
    for (&path, text) in files {
        // Test declarations can shadow production names. They cannot be
        // production callees or automatic source evidence.
        if test_source(path) {
            continue;
        }
        let f = navigation::Functions::new(path, text);
        let scope = hits(path.rsplit_once('.')?.0, &terms);
        let lines = text.lines().collect::<Vec<_>>();
        for name in f.names() {
            scanned += 1;
            if scanned > 512 {
                return None;
            }
            let Some(line) = f.line(name) else {
                // A competing duplicate may not be silently discarded.
                if hits(name, &terms).len() >= 2 {
                    return None;
                }
                continue;
            };
            let row = line - 1;
            let sig = lines[row].split_once('{')?.0;
            let doc = row
                .checked_sub(1)
                .and_then(|i| lines[i].trim().strip_prefix("//"))
                .unwrap_or("");
            let score = rank(name, sig, doc, &scope, &terms, || {
                let mut related = Terms::new();
                if let Some(body) = f.window(name) {
                    let masked = navigation::mask(path, body);
                    if let Some((_, expr)) = masked.split_once('{') {
                        for (key, qualified) in calls(expr).take(8) {
                            if !qualified {
                                related.extend(hits(key.as_str(), &terms));
                            }
                        }
                    }
                }
                related
            });
            if score > 1 {
                scores.push((score, (path, name.to_owned())));
            }
        }
        index.insert(path, f);
    }
    // A helper can match more words than its caller. Resolve only close
    // competitors, on the same validated graph used for the packet.
    let best = scores.iter().map(|(score, _)| *score).max()?;
    scores.retain(|(score, _)| *score + 1 >= best);
    if scores.len() > MODULES {
        return None;
    }
    let mut winner = None;
    let mut supported = Vec::new();
    for (_, (path, name)) in &scores {
        let Some((paths, chain)) = trace(files, &index, path, name) else {
            continue;
        };
        if scores.iter().all(|(_, (p, n))| {
            chain
                .iter()
                .any(|(file, symbol, _)| file == p && symbol == n)
        }) {
            if winner.is_some() {
                return None;
            }
            winner = Some((paths, chain));
        } else if path.ends_with(".go") && scores.len() > 1 {
            // A Go test may corroborate an already eligible production root,
            // never supply a missing definition or enter the packet.
            supported.push((*path, name, (paths, chain)));
        }
    }
    if winner.is_some() || supported.len() < 2 {
        return winner.map(|(paths, chain)| Resolution {
            paths,
            chain,
            index,
        });
    }
    let mut selected = None;
    let mut scanned_tests = 0;
    for (&file, source) in files.iter().filter(|(p, _)| p.ends_with("_test.go")) {
        let tests = navigation::Functions::new(file, source);
        for test in tests.names() {
            scanned_tests += 1;
            if scanned_tests > 64 {
                return None;
            }
            let Some(label) = test.strip_prefix("Test") else {
                continue;
            };
            let words = navigation::words(label);
            if words.len() < 2 || !words.is_subset(&terms) {
                continue;
            }
            let body = navigation::mask(file, tests.window(test)?);
            for (key, qualified) in calls(body.split_once('{')?.1) {
                if qualified {
                    continue;
                }
                for (i, (path, name, _)) in supported.iter().enumerate() {
                    if key.as_str() == name.as_str()
                        && linked(file, source, &files[path], path, name)
                    {
                        if selected.is_some_and(|prior| prior != i) {
                            return None;
                        }
                        selected = Some(i);
                    }
                }
            }
        }
    }
    let (paths, chain) = supported.swap_remove(selected?).2;
    Some(Resolution {
        paths,
        chain,
        index,
    })
}

type Chain<'a> = Vec<(&'a str, String, usize)>;

fn trace<'a>(
    files: &BTreeMap<&'a str, String>,
    index: &BTreeMap<&'a str, navigation::Functions<'_>>,
    path: &'a str,
    name: &str,
) -> Option<(Vec<&'a str>, Chain<'a>)> {
    let mut paths = vec![path];
    let mut queue = vec![(path, name.to_owned(), 0)];
    let mut cursor = 0;
    while cursor < queue.len() {
        let (path, ref name, depth) = queue[cursor];
        let window = index[path].window(name)?;
        if window.contains("${") {
            return None;
        }
        let body = navigation::mask(path, window);
        let (signature, expr) = body.split_once('{')?;
        if !inputs_known(signature, expr) {
            return None;
        }
        for (i, (key, qualified)) in calls(expr).enumerate() {
            if i >= 8 || qualified || depth >= 2 {
                return None;
            }
            let mut defs = index.iter().filter(|(p, f)| {
                Path::new(**p).extension() == Path::new(path).extension()
                    && f.names().any(|n| n == key.as_str())
            });
            let (&target, _) = defs.next()?;
            if defs.next().is_some()
                || (target != path
                    && !linked(path, &files[path], &files[target], target, key.as_str()))
            {
                return None;
            }
            if let Some(pos) = queue
                .iter()
                .position(|(p, n, _)| *p == target && n == key.as_str())
            {
                if pos <= cursor {
                    return None;
                }
                continue;
            }
            if queue.len() >= 8 {
                return None;
            }
            queue.push((target, key.as_str().to_owned(), depth + 1));
            if !paths.contains(&target) {
                paths.push(target);
            }
            if paths.len() > MODULES {
                return None;
            }
        }
        cursor += 1;
    }
    paths.sort_unstable();
    Some((paths, queue))
}

#[test]
fn discovery_requires_a_unique_link_and_disregards_comments() {
    let mut files=BTreeMap::from([
        ("app.ts", "import { delta } from './math.ts';\nexport function taxRefund(n:number){ return delta(n); }".to_owned()),
        ("math.ts","export function delta(n:number){ return n+2; }".to_owned()),
        ("extra.ts","// function refundTax() {}".to_owned()),
    ]);
    let ask = "Explain refund tax";
    assert_eq!(pick(&files, ask), Some(vec!["app.ts", "math.ts"]));
    files.insert("extra.ts", "function delta() {}".into());
    assert_eq!(pick(&files, ask), None);
    files.remove("extra.ts");
    files.insert(
        "app.ts",
        "function taxRefund(n:number){return delta(n);}".into(),
    );
    assert_eq!(pick(&files, ask), None);
    files.remove("math.ts");
    assert_eq!(pick(&files, ask), None);
}

// Rank names only. Never sample the first N files from a large tree.
// A directory tie is safe only when both paths belong to the same scope.
fn shortlist<'a>(inventory: &'a str, prompt: &str) -> Option<Vec<&'a str>> {
    const LIMIT: usize = 64;
    let mut paths = inventory
        .split_terminator('\0')
        .filter(|p| super::super::input::eligible(p))
        .take(4097)
        .collect::<Vec<_>>();
    if paths.is_empty() || paths.len() > 4096 {
        return None;
    }
    if paths.len() > LIMIT {
        let names = paths
            .iter()
            .filter_map(|&path| Some((path.rsplit_once('.')?.0, Path::new(path).parent()?)));
        let terms = navigation::words(prompt);
        let dir = strongest(names.map(|(name, target)| (hits(name, &terms).len(), target)))?;
        paths.retain(|p| Path::new(p).parent() == Some(dir));
    }
    (paths.len() <= LIMIT).then_some(paths)
}

#[test]
fn large_trees_require_one_bounded_scope() {
    let mut tree = (0..70)
        .map(|i| format!("misc/unit{i}.go\0"))
        .collect::<String>();
    let ask = "Trace ticket refund";
    assert!(shortlist(&tree, ask).is_none());
    tree.push_str("ticket/refund.go\0ticket/base.go\0ticket/refund_test.go\0");
    assert_eq!(shortlist(&tree, ask).unwrap().len(), 3);
    tree.push_str("old/ticket_refund.go\0");
    assert!(shortlist(&tree, ask).is_none());
    assert!(shortlist(&tree.repeat(60), ask).is_none());
}

// The graph is already closed over verified definitions. Use compact edges
// only for a structural question. Mixed tasks need the actual bodies.
pub(super) fn structural_request(prompt: &str) -> bool {
    pattern!(r"(?i)^(?:(?:trace|show|list|explain) (?:the )?(?:call graph|call chain|dependencies|call path) (?:of|for) |which functions are called by )[a-z_0-9 -]+[?.]?$").is_match(prompt)
}

fn structural(prompt: &str) -> bool {
    structural_request(prompt) && !pattern!(r"(?i)\b(and|also|then|or|why|how|change|fix|repair|debug|return|returns|value|values|output|compute|test|implement|update|with|plus)\b").is_match(prompt)
}

fn project(
    index: &BTreeMap<&str, navigation::Functions<'_>>,
    paths: &[&str],
    chain: &Chain<'_>,
    compact: bool,
) -> Option<(usize, usize, bool)> {
    let mut bodies = String::new();
    let mut edges = String::new();
    for &path in paths {
        let functions = &index[path];
        writeln!(bodies, "{path}").ok()?;
        if compact {
            writeln!(edges, "{path}").ok()?;
        }
        for (_, name, _) in chain.iter().filter(|(p, _, _)| *p == path) {
            let window = functions.window(name)?;
            writeln!(bodies, "{}", window.trim_end()).ok()?;
            if compact {
                let code = navigation::mask(path, window);
                let (_, expr) = code.split_once('{')?;
                write!(edges, "{name} ->").ok()?;
                for (callee, _) in calls(expr) {
                    write!(edges, " {}", callee.as_str()).ok()?;
                }
                edges.push('\n');
            }
        }
    }
    let outline = compact && edges.len() < bodies.len();
    let selected = if outline { &edges } else { &bodies };
    (selected.len() <= PACKET && safe(selected)).then_some((bodies.len(), selected.len(), outline))
}

pub(super) fn select(
    root: &Path,
    prompt: &str,
    head: &str,
    mut recent: impl FnMut(&str) -> bool,
) -> Option<Plan> {
    if prompt.contains(['/', '\\', '`'])
        || pattern!(r"\w\.\w|(?i)\b(?:only these|credentials?|secrets?|passwords?)\b")
            .is_match(prompt)
    {
        return None;
    }
    let mut cmd = store::git_command(root);
    cmd.args(["ls-files", "-z", "--", "*.go", "*.ts", "*.rs"]);
    let out =
        crate::subprocess::execute_with_limit(cmd, Duration::from_millis(60), 256 * 1024).ok()?;
    if out.code != 0 {
        return None;
    }
    let paths = shortlist(std::str::from_utf8(&out.stdout).ok()?, prompt)?;
    let dir = File::open(root).ok()?;
    let mut files = BTreeMap::new();
    let mut room = 128 * 1024;
    for path in paths {
        let text = navigation::read_bounded(&dir, path, room.min(16384)).ok()?;
        room -= text.len() as u64;
        files.insert(path, text);
    }
    let Resolution {
        paths: chosen,
        chain,
        index,
    } = resolve(&files, prompt)?;
    let packet = verified_files(root, &chosen, Some(head), Some(&files))?;
    if !safe(&packet) {
        return None;
    }
    // Verify the entire chain before projecting any subset. Reuse is a
    // shadow estimate, never a claim about provider cache contents.
    let missing: Vec<_> = chosen.iter().copied().filter(|p| !recent(p)).collect();
    if missing.is_empty() {
        return Some(Plan::Reuse);
    }
    let (full, bytes, outline) = project(&index, &missing, &chain, structural(prompt))?;
    Some(Plan::Adaptive(
        if missing.len() < chosen.len() {
            15
        } else if chosen.len() == MODULES {
            14
        } else {
            13
        },
        Projection {
            sizes: [full, bytes, usize::from(outline)],
            files: missing
                .iter()
                .map(|&path| (path.to_owned(), files[path].len()))
                .collect(),
        },
    ))
}

#[test]
fn descriptions_need_code_support_and_a_clear_winner() {
    let mut files = BTreeMap::from([(
        "core.rs",
        "// parcels lost in transit\npub fn settle(n:i32)->i32 { n }".to_owned(),
    )]);
    let prompt = "Inspect parcels lost in transit by distance";
    assert!(pick(&files, prompt).is_none());
    files.insert(
        "core.rs",
        "// parcels lost in transit\npub fn settle(distance:i32)->i32 { distance }".into(),
    );
    assert_eq!(pick(&files, prompt), Some(vec!["core.rs"]));
    files.insert(
        "old.rs",
        "// parcels lost in transit\npub fn adjust(distance:i32)->i32 { distance+1 }".into(),
    );
    assert!(pick(&files, prompt).is_none());
}

#[test]
fn follow_validated_edges_and_reject_missing_or_dynamic_inputs() {
    let mut files = BTreeMap::from([
        (
            "core.rs",
            "use crate::band::credit;\npub fn refund_total(days:i32)->i32 { credit(days)+2 }"
                .into(),
        ),
        (
            "band.rs",
            "use crate::limit::cap;\npub fn credit(days:i32)->i32 { cap(days)*3 }".into(),
        ),
        ("limit.rs", "pub fn cap(x:i32)->i32 { x }".into()),
    ]);
    let prompt = "Inspect total refund";
    assert_eq!(
        pick(&files, prompt),
        Some(vec!["band.rs", "core.rs", "limit.rs"])
    );
    for expr in [
        "more(x)",
        "x+unbound",
        "x+FEE",
        "x.method()",
        "cap(x)",
        "x(1)",
        "lib::cost(x)",
        "cost!(x)",
    ] {
        files.insert("limit.rs", format!("pub fn cap(x:i32)->i32 {{ {expr} }}"));
        assert!(pick(&files, prompt).is_none(), "{expr}");
    }
    files.remove("limit.rs");
    assert!(pick(&files, prompt).is_none());
}

#[test]
fn ternary_operands_still_require_known_bindings() {
    let sig = "export function limit(days:number) ";
    assert!(inputs_known(
        sig,
        "return days < 0 ? 0 : days > 30 ? 30 : days;"
    ));
    for body in [
        "return days ? missing : 0;",
        "return days : 0;",
        "return costs::base(days);",
        "return days ? price.value : 0;",
    ] {
        assert!(!inputs_known(sig, body));
    }
}

#[test]
fn behavior_bridge_requires_an_independent_unqualified_call() {
    let ask = "Inspect parcels by weight after handling";
    let select = |expr: &str| {
        let files = BTreeMap::from([(
            "core.go",
            format!(
                "package shipping\nfunc parcelFee(weight int) int {{ return {expr} }}\nfunc handling(n int) int {{ return n*9 }}"
            ),
        )]);
        pick(&files, ask).is_some()
    };
    assert!(select("handling(weight)"));
    for expr in [
        "weight /* handling(weight) */",
        "other.handling(weight)",
        "weight",
        "missing(weight)",
    ] {
        assert!(!select(expr));
    }
}

#[test]
fn related_competitors_need_a_unique_verified_root() {
    for (entry, helper, ask) in [
        (
            "videoPlayback",
            "chargeMinutes",
            "Repair video playback. Once the free preview expires charge every started minute, including a single leftover second.",
        ),
        (
            "museumAdmission",
            "groupPrice",
            "Fix museum admission. Groups of at least a dozen visitors qualify for the discounted per-person price. Keep the booking fee.",
        ),
        (
            "inventoryReplenishment",
            "orderSize",
            "Fix inventory replenishment. Restock up to 150 units whenever stock falls below the reorder point. Preserve the minimum batch size.",
        ),
    ] {
        let mut files = BTreeMap::from([
            (
                "api.go",
                format!("package main\nfunc {entry}(n int) int {{return {helper}(n)}}"),
            ),
            (
                "helper.go",
                format!("package main\nfunc {helper}(n int) int {{return minimumBatch(n)}}"),
            ),
            (
                "limit.go",
                "package main\nfunc minimumBatch(n int) int {return n}".to_owned(),
            ),
            (
                "api_test.go",
                format!("package main\nfunc {entry}(n int) int {{return 0}}"),
            ),
        ]);
        assert_eq!(
            pick(&files, ask),
            Some(vec!["api.go", "helper.go", "limit.go"]),
            "{entry}"
        );
        files.insert("legacy.go", files["api.go"].clone());
        assert!(pick(&files, ask).is_none());
    }
}

#[test]
fn reject_unrelated_ties_and_test_only_edges() {
    let mut f=BTreeMap::from([
        ("app.ts","import {amountDue} from './fee.ts';\nexport function billTotal(n:number){return amountDue(n)}".to_owned()),
        ("fee.ts","export function amountDue(n:number){return n}".to_owned()),
    ]);
    let ask = "Explain bill total and amount due";
    assert_eq!(pick(&f, ask), Some(vec!["app.ts", "fee.ts"]));
    f.insert(
        "other.ts",
        "export function totalAmount(n:number){return n}".into(),
    );
    assert!(pick(&f, ask).is_none());
    f.remove("other.ts");
    let helper = f.remove("fee.ts").unwrap();
    f.insert("fee.test.ts", helper);
    assert!(pick(&f, ask).is_none());
}

#[test]
fn matching_go_tests_only_break_verified_ties() {
    let mut files = BTreeMap::from([
        (
            "current.go",
            "package api\nfunc accountBalance(n int) int {return n}".to_owned(),
        ),
        (
            "past.go",
            "package api\nfunc accountHistory(n int) int {return n}".to_owned(),
        ),
    ]);
    let ask = "Check account balance and account history after payment reversal";
    assert!(pick(&files, ask).is_none());
    for (body, expected) in [
        ("accountBalance(1)", Some(vec!["current.go"])),
        ("accountBalance(1); accountHistory(2)", None),
        ("other.accountBalance(1)", None),
        ("// accountBalance(1)\n", None),
    ] {
        files.insert(
            "payment_test.go",
            format!("package api\nfunc TestPaymentReversal(t *testing.T) {{ {body} }}"),
        );
        assert_eq!(pick(&files, ask), expected);
        assert!(pick(&files, "Check account balance and account history").is_none());
    }
}

#[test]
fn structural_questions_are_narrow_and_body_budget_fails_closed() {
    let mixed = "List dependencies of carton stamp and repair it";
    assert!(requests_source(mixed) && !structural(mixed));
    assert!(!requests_source(
        "List dependencies of carton stamp without source"
    ));
    for task in [
        "List dependencies of carton stamp",
        "Trace the call graph of carton stamp",
        "Show the call chain for carton stamp",
    ] {
        assert!(structural(task) && requests_source(task));
    }
    for task in [
        "What calls carton stamp?",
        "Trace carton stamp",
        "Trace dependencies of carton stamp and fix it",
        "List dependencies of carton stamp plus output",
        "Debug carton stamp",
    ] {
        assert!(!structural(task));
    }
    for (path, src) in [
        ("a.rs", "pub fn carton_stamp(x:i32)->i32 { x+1 }"),
        (
            "a.ts",
            "export function cartonStamp(x:number){ return x+1; }",
        ),
        ("a.go", "func cartonStamp(x int) int { return x+1 }"),
    ] {
        let files = BTreeMap::from([(
            path,
            src.replace("x+1", &format!("x{}+1", " ".repeat(PACKET))),
        )]);
        let found = resolve(&files, "Trace carton stamp").unwrap();
        assert!(project(&found.index, &found.paths, &found.chain, false).is_none());
        let (body, outline, used) =
            project(&found.index, &found.paths, &found.chain, true).unwrap();
        assert!(used && body > PACKET && outline < PACKET);
    }
}
