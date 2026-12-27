//! Ephemeral views over discovery's bounded graph. Only counts leave this module.
use super::*;

pub(super) struct Packet {
    pub(super) text: String,
    pub(super) full: usize,
    pub(super) kind: usize, // Serialized projection tag. 0 bodies, 1 edges, 2 mixed.
}

// Keep every dependency visible. Never cut a function mid-body. Promote
// the root first, then relevant helpers, then nearer ones in traversal order.
pub(super) fn pack(graph: &Resolution<'_>, missing: &[&str], prompt: &str) -> Option<Packet> {
    struct Part<'a> {
        depth: usize,
        name: &'a str,
        path: &'a str,
        body: &'a str,
        stub: String,
        omitted: bool,
    }
    let compact = structural(prompt);
    let mut parts = Vec::new();
    let mut full = 0;
    for (path, name, depth) in &graph.chain {
        if !missing.contains(path) {
            continue;
        }
        let body = graph.index[path].window(name)?.trim_end();
        let stub = if compact {
            let code = navigation::mask(path, body);
            let mut edges = format!("{name} ->");
            for (callee, _) in calls(code.split_once('{')?.1) {
                write!(edges, " {}", callee.as_str()).ok()?;
            }
            edges
        } else {
            format!("{} [body omitted]", body.split_once('{')?.0.trim_end())
        };
        parts.push(Part {
            depth: *depth,
            name,
            path,
            body,
            stub,
            omitted: false,
        });
        full += body.len() + 1;
    }

    let labels: usize = missing.iter().map(|p| p.len() + 1).sum();
    full += labels;
    let floor = labels
        + parts
            .iter()
            .map(|p| p.body.len().min(p.stub.len()) + 1)
            .sum::<usize>();
    let mut room = PACKET.checked_sub(floor)?;
    let mut text = String::with_capacity(full.min(PACKET));
    let mut omissions = 0;
    // Only sort when bodies compete for space. A complete packet
    // retains source traversal order and does no ranking work.
    if !compact && full > PACKET {
        let terms = navigation::words(prompt);
        parts.sort_by_cached_key(|p| {
            (
                p.depth != 0,
                std::cmp::Reverse(hits(p.name, &terms).len()),
                p.depth,
            )
        });
    }
    for part in &mut parts {
        let extra = part.body.len().saturating_sub(part.stub.len());
        part.omitted = extra > 0 && (compact || extra > room);
        if part.omitted {
            if !compact && part.depth == 0 {
                return None;
            }
            omissions += 1;
        } else {
            room -= extra;
        }
    }
    for path in missing {
        writeln!(text, "{path}").ok()?;
        for p in parts.iter().filter(|p| p.path == *path) {
            writeln!(text, "{}", if p.omitted { p.stub.as_str() } else { p.body }).ok()?;
        }
    }
    if text.is_empty() || text.len() > PACKET || !safe(&text) {
        return None;
    }
    Some(Packet {
        text,
        full,
        kind: if omissions == 0 {
            0
        } else if compact {
            1
        } else {
            2
        },
    })
}

// Share the bounded test walk between tie resolution and impact lookup.
// Ambiguity or excess work cannot silently select the first candidate.
pub(super) fn go_calls<'a>(
    files: &BTreeMap<&'a str, String>,
    mut visit: impl FnMut(&'a str, &str, &str) -> Option<()>,
) -> Option<()> {
    let mut scanned = 0;
    for (&file, src) in files.iter().filter(|(p, _)| p.ends_with("_test.go")) {
        let tests = navigation::Functions::new(file, src);
        for test in tests.names() {
            scanned += 1;
            if scanned > 64 {
                return None;
            }
            let Some(label) = test.strip_prefix("Test") else {
                continue;
            };
            let masked = navigation::mask(file, tests.window(test)?);
            let (sig, body) = masked.split_once('{')?;
            if label.is_empty()
                || label.starts_with(char::is_lowercase)
                || !sig.contains("*testing.T)")
            {
                continue;
            }
            for (i, (token, qualified)) in calls(body).enumerate() {
                if i >= 32 {
                    return None;
                }
                if !qualified {
                    visit(file, label, token.as_str())?;
                }
            }
        }
    }
    Some(())
}

// A lead is a file to inspect, never proof of coverage or permission to run.
// Require the same package or a direct import, then prefer the closest call.
pub(super) fn affected<'a>(
    files: &BTreeMap<&'a str, String>,
    graph: &Resolution<'a>,
) -> Option<&'a str> {
    let root = graph.chain.first()?.0;
    let mut best = None;
    let mut consider = |file: &'a str, key: &str| {
        for (path, name, depth) in &graph.chain {
            if name == key && linked(file, &files[file], &files[path], path, name) {
                let candidate = (*depth, file);
                if best.is_none_or(|b| candidate < b) {
                    best = Some(candidate);
                }
            }
        }
        Some(())
    };
    if root.ends_with(".go") {
        go_calls(files, |file, _, key| consider(file, key))?;
    } else {
        for (&file, src) in files.iter().filter(|(p, _)| {
            test_source(p) && Path::new(p).extension() == Path::new(root).extension()
        }) {
            let masked = navigation::mask(file, src);
            let marker = if file.ends_with(".rs") {
                pattern!(r"(?m)^\s*#\[test\]\s*fn\s+\w+\s*\(")
            } else {
                pattern!(r"(?m)^\s*(?:it|test)\s*\(")
            };
            if let Some(start) = marker.find(&masked) {
                for (token, qualified) in calls(&masked[start.start()..]).take(32) {
                    if !qualified {
                        consider(file, token.as_str())?;
                    }
                }
            }
        }
    }
    best.map(|(_, path)| path)
}

#[test]
fn imported_test_leads_need_a_matching_binding_and_real_call() {
    for (path, definition, spec, example) in [
        (
            "fare.ts",
            "export function expressFare(x:number){return x+1;}",
            "fare.spec.ts",
            "import {expressFare} from './fare.ts';\ntest('fare',()=>expressFare(1));",
        ),
        (
            "fare.rs",
            "pub fn express_fare(x:i32)->i32 {x+1}",
            "fare_test.rs",
            "use crate::fare::express_fare;\n#[test] fn price(){express_fare(1);}",
        ),
    ] {
        for (sample, expected) in [
            (example.to_string(), Some(spec)),
            (example.replace("(1)", "").replace("=>", "=>// "), None),
            (
                example
                    .replace("fare::", "other::")
                    .replace("./fare", "./other"),
                None,
            ),
        ] {
            let files = BTreeMap::from([(path, definition.to_owned()), (spec, sample)]);
            let graph = resolve(&files, "Check express fare").unwrap();
            assert_eq!(affected(&files, &graph), expected);
            assert_eq!(graph.paths, [path]);
        }
    }
}

#[test]
fn task_relevance_precedes_distance_without_losing_the_root() {
    let files = BTreeMap::from([(
        "bill.go",
        format!(
            "package a\nfunc freightBill(n int) int {{ return base(n) }}\nfunc base(n int) int {{return levy(n){} }}\nfunc levy(n int) int {{return n{} }}",
            "+1".repeat(450),
            "+2".repeat(450)
        ),
    )]);
    for focus in ["levy", "base"] {
        let prompt = format!("Fix freight bill {focus}");
        let graph = resolve(&files, &prompt).unwrap();
        let view = pack(&graph, &graph.paths, &prompt).unwrap();
        assert_eq!(view.kind, 2);
        assert!(view.text.len() <= PACKET && view.full > PACKET);
        assert!(view.text.contains("return base(n)"));
        assert!(view.text.contains(&format!("func {focus}(n int) int {{")));
        assert_eq!(view.text.matches("[body omitted]").count(), 1);
    }
}

#[test]
fn test_leads_are_bounded_and_never_join_the_source() {
    let mut files = BTreeMap::from([(
        "a.go",
        "package a\nfunc expressFare(x int) int {return tax(x)}\nfunc tax(x int) int {return x+2}"
            .into(),
    )]);
    for (pkg, body, yes) in [
        ("a", "expressFare(3)", true),
        ("a", "tax(3)", true),
        ("a", "other.tax(3)", false),
        ("b", "expressFare(3)", false),
        ("a", "// tax(3)\n", false),
    ] {
        files.insert(
            "a_test.go",
            format!("package {pkg}\nfunc TestFare(t *testing.T) {{ {body} }}"),
        );
        let graph = resolve(&files, "Check express fare").unwrap();
        assert_eq!(affected(&files, &graph).is_some(), yes);
        assert_eq!(graph.paths, ["a.go"]);
    }
}
