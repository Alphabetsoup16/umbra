//! Optional syntax fallback. Only the verified buffer enters the parser, never a project path.
use super::{PACKET, Plan, safe};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
    process::Command,
    time::Duration,
};

fn executable() -> Option<&'static str> {
    [
        "/opt/homebrew/bin/ast-grep",
        "/usr/local/bin/ast-grep",
        "/usr/bin/ast-grep",
    ]
    .into_iter()
    .find(|s| Path::new(s).is_file())
}

pub(super) fn trace(path: &str, src: &str, target: &str) -> Option<Plan> {
    if !src.contains(target)
        || src.len() > 65536
        || src
            .bytes()
            .any(|b| b.is_ascii_control() && !matches!(b, b'\t' | b'\n' | b'\r'))
    {
        return None;
    }
    let exe = executable()?;
    let (lang, decl, call) = match path.rsplit_once('.')?.1 {
        "go" => ("Go", "function_declaration", "call_expression"),
        "ts" => ("TypeScript", "function_declaration", "call_expression"),
        "rs" => ("Rust", "function_item", "call_expression"),
        "py" => ("Python", "function_definition", "call"),
        _ => return None,
    };
    let rules = format!(
        "id: def
language: {lang}
rule: {{kind: {decl}}}
---
id: call
language: {lang}
rule:
  kind: identifier
  inside: {{kind: {call}, field: function}}
---
id: other
language: {lang}
rule:
  kind: identifier
  not:
    inside: {{kind: {call}, field: function}}"
    );
    let mut cmd = Command::new(exe);
    cmd.current_dir("/")
        .env_clear()
        .env("RAYON_NUM_THREADS", "1")
        .args(["scan", "--stdin", "--inline-rules", &rules, "--json=stream"]);
    let (input, mut writer) = std::io::pipe().ok()?;
    let bytes = src.as_bytes().to_owned();
    std::thread::Builder::new()
        .spawn(move || writer.write_all(&bytes))
        .ok()?;
    let out = crate::subprocess::execute_input(
        cmd,
        Duration::from_millis(75),
        crate::LIMIT,
        input.into(),
    )
    .ok()?;
    if out.code != 0 || !out.stderr.is_empty() {
        return None;
    }
    select(path, src, target, std::str::from_utf8(&out.stdout).ok()?)
}

fn select(path: &str, src: &str, target: &str, rows: &str) -> Option<Plan> {
    let mut defs = BTreeMap::new();
    let mut nested = BTreeSet::new();
    let mut calls = Vec::new();
    let mut others = BTreeSet::new();
    for line in rows.lines() {
        let row: serde_json::Value = serde_json::from_str(line).ok()?;
        let span = &row["range"]["byteOffset"];
        let start = usize::try_from(span["start"].as_u64()?).ok()?;
        let end = usize::try_from(span["end"].as_u64()?).ok()?;
        let text = src.get(start..end)?;
        if text != row["text"].as_str()? {
            return None;
        }
        match row["ruleId"].as_str()? {
            "call" => calls.push((start, text)),
            "other" => {
                others.insert((text, start));
            }
            "def" => {
                let Some(cap) =
                    pattern!(r"^(?:pub |async )*(?:func|fn|def|function)\s+([A-Za-z_]\w*)\s*[(\[]")
                        .captures(text)
                else {
                    continue;
                };
                let name = cap.get(1)?.as_str();
                let prefix = src[..start].rsplit('\n').next()?;
                // Nested definitions invalidate their own name and containing
                // body, without discarding unrelated module-level functions.
                let top = matches!(prefix, "" | "export ");
                if !top {
                    nested.insert(start);
                }
                defs.entry(name)
                    .and_modify(|v| *v = None)
                    .or_insert(top.then_some((start, end)));
            }
            _ => return None,
        }
    }
    defs.retain(|_, span| span.is_some_and(|(lo, hi)| nested.range(lo..hi).next().is_none()));
    calls.sort_unstable();
    let mut packet = format!("{path}\n");
    let mut queue = vec![(target, 0)];
    let mut included = 0;
    let mut i = 0;
    while i < queue.len() {
        let (name, depth) = queue[i];
        i += 1;
        let (lo, hi) = (*defs.get(name)?)?;
        let body = &src[lo..hi];
        if packet.len() + body.len() + 1 > PACKET {
            if depth == 0 {
                return None;
            }
            continue;
        }
        included += 1;
        packet.push_str(body);
        packet.push('\n');
        if depth == 2 {
            continue;
        }
        for &(pos, key) in &calls {
            if !(lo..hi).contains(&pos) || !defs.contains_key(key) {
                continue;
            }
            if others.range((key, lo)..(key, hi)).next().is_some() {
                continue;
            }
            if queue.iter().any(|&(k, d)| k == key && d <= depth) {
                return None;
            }
            if !queue.iter().any(|&(k, _)| k == key) && queue.len() < 4 {
                queue.push((key, depth + 1));
            }
        }
    }
    if included < 2 || !safe(&packet) {
        return None;
    }
    Some(Plan::LocalTrace(packet))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_untrusted_ranges() {
        for rows in [
            r#"{"ruleId":"def","text":"x","range":{"byteOffset":{"start":0,"end":1}}}"#,
            r#"{"range":{"byteOffset":{"start":9,"end":2}}}"#,
            "bad",
        ] {
            assert!(select("a.py", "def f(): pass", "f", rows).is_none());
        }
    }

    #[test]
    fn syntax_is_partial_and_limited_to_free_calls() {
        if executable().is_none() {
            return;
        }
        let go = "package example\nfunc entry(){ one(); one(); s.fake(); _ = \"fake()\" /* fake() */ }\nfunc one(){ two() }\nfunc two(){ three() }\nfunc three(){}\nfunc fake(){}\nfunc shadow(one func()){ one() }\nfunc local(){ one := func(){}; one() }";
        let Some(Plan::LocalTrace(packet)) = trace("a.go", go, "entry") else {
            panic!()
        };
        assert!(
            packet.contains("func two")
                && !packet.contains("func three")
                && !packet.contains("func fake")
        );
        for name in ["shadow", "local", "absent"] {
            assert!(trace("a.go", go, name).is_none())
        }
        let large = format!(
            "package p\nfunc entry(){{ big(); small() }}\nfunc big(){{ extra() /*{}*/ }}\nfunc small(){{}}\nfunc extra(){{}}",
            "x".repeat(PACKET)
        );
        let Some(Plan::LocalTrace(packet)) = trace("a.go", &large, "entry") else {
            panic!()
        };
        assert!(
            packet.contains("func small")
                && !packet.contains("func big")
                && !packet.contains("func extra")
        );
        assert!(trace("a.go", &format!("{large}{}", " ".repeat(65536)), "entry").is_none());
        for (file, text) in [
            ("a.go", "package a\nfunc entry(){ one() }\nfunc one(){}"),
            ("a.rs", "fn entry(){ one(); }\nfn one(){}"),
            ("a.ts", "function entry(){ one(); }\nfunction one(){}"),
            ("a.py", "def entry(): return one()\ndef one(): return 2"),
        ] {
            let Some(Plan::LocalTrace(packet)) = trace(file, text, "entry") else {
                panic!("{file}")
            };
            assert!(packet.len() <= PACKET && packet.matches("one(").count() == 2);
            assert!(trace(file, &text.replace("one()", "one(\"password\")"), "entry").is_none());
        }
        let other = "class Other:\n    def unrelated(self): pass\ndef entry(): return one()\ndef one(): return 2";
        assert!(trace("a.py", other, "entry").is_some());
        assert!(trace("a.py", &other.replace("unrelated", "one"), "entry").is_none());
        for src in [
            "def entry():\n    def inner(): return one()\n    return 1",
            "def entry(one): return one()",
            "def entry(): return obj.one()",
            "def entry(): return 'one()'",
            "def entry(): return one()\ndef one(): pass",
        ] {
            assert!(trace("a.py", &format!("{src}\ndef one(): return 5"), "entry").is_none());
        }
    }
}
