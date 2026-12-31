//! Bounded Tree-sitter queries through the installed ast-grep. Only the verified buffer enters the parser, never a project path.
use super::{PACKET, Plan, plain_text, safe};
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

fn grammar(path: &str) -> Option<(&'static str, &'static str, &'static str)> {
    Some(match path.rsplit_once('.')?.1 {
        "go" => ("Go", "function_declaration", "call_expression"),
        "ts" => ("TypeScript", "function_declaration", "call_expression"),
        "rs" => ("Rust", "function_item", "call_expression"),
        "py" => ("Python", "function_definition", "call"),
        _ => return None,
    })
}

pub(super) fn trace(path: &str, src: &str, target: &str) -> Option<Plan> {
    if !src.contains(target) || src.len() > 65536 || !plain_text(src) {
        return None;
    }
    let (lang, decl, call) = grammar(path)?;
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
    let rows = scan(src, &rules, Duration::from_millis(75))?;
    select(path, src, target, &rows)
}

fn scan(src: &str, rules: &str, budget: Duration) -> Option<String> {
    let mut cmd = Command::new(executable()?);
    cmd.current_dir("/")
        .env_clear()
        .env("RAYON_NUM_THREADS", "1")
        .args(["scan", "--stdin", "--inline-rules", rules, "--json=stream"]);
    let (input, mut writer) = std::io::pipe().ok()?;
    let bytes = src.as_bytes().to_owned();
    std::thread::Builder::new()
        .spawn(move || writer.write_all(&bytes))
        .ok()?;
    let out = crate::subprocess::execute_input(cmd, budget, crate::LIMIT, input.into()).ok()?;
    if out.code != 0 || !out.stderr.is_empty() {
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

// The parser gets fixed rules only. Neither the user's identifier nor
// repository paths enter its arguments. A syntax match is not name resolution.
fn direct(path: &str, src: &str, target: &str, budget: Duration) -> Option<bool> {
    let (lang, _, call) = grammar(path)?;
    let rules = format!(
        "id: direct\nlanguage: {lang}\nrule:\n  kind: identifier\n  inside: {{kind: {call}, field: function}}"
    );
    let output = scan(src, &rules, budget)?;
    let mut found = false;
    for line in output.lines() {
        let row: serde_json::Value = serde_json::from_str(line).ok()?;
        if row["ruleId"] != "direct" {
            return None;
        }
        let (_, _, text) = span(src, &row)?;
        found |= text == target;
    }
    Some(found)
}

pub(in crate::predict::learning) fn callers(
    root: &Path,
    head: &str,
    prompt: &str,
) -> Option<Vec<(String, bool)>> {
    if prompt.len() > 200 || !prompt.is_ascii() || prompt.bytes().any(|b| b.is_ascii_control()) {
        return None;
    }
    let captures = pattern!(
        r"(?i)^(?:who calls|what calls|which files call|",
        r"(?:find|show|list|trace|inspect) (?:all |the )?callers (?:of|for)) ",
        r"([a-z_][a-z_0-9]{2,79})(?:\(\))?[?.]?$"
    )
    .captures(prompt.trim())?;
    let target = captures.get(1)?.as_str();
    if !safe(prompt) {
        return None;
    }
    executable()?;
    let mut cmd = crate::store::git_command(root);
    cmd.args(["ls-files", "-z", "--", "*.go", "*.ts", "*.rs", "*.py"]);
    let out = crate::subprocess::execute_with_limit(cmd, Duration::from_millis(60), 65536).ok()?;
    if out.code != 0 {
        return None;
    }
    let listing = std::str::from_utf8(&out.stdout).ok()?;
    let eligible: Vec<_> = listing
        .split_terminator('\0')
        .filter(|p| super::super::input::eligible(p))
        .take(257)
        .collect();
    if !(2..=256).contains(&eligible.len()) {
        return None;
    }
    // Use the index for the cheap text baseline. Pass the name over stdin,
    // never to a shell or the process list. No lazy fetch or text conversion.
    let mut cmd = crate::store::git_command(root);
    cmd.env("GIT_NO_LAZY_FETCH", "1")
        .args([
            "--no-replace-objects",
            "--literal-pathspecs",
            "grep",
            "--cached",
            "--threads=1",
            "--no-textconv",
            "-l",
            "-z",
            "-w",
            "-F",
            "-f",
            "-",
            "--",
        ])
        .args(&eligible);
    let (input, mut writer) = std::io::pipe().ok()?;
    writeln!(writer, "{target}").ok()?;
    drop(writer);
    let matches =
        crate::subprocess::execute_input(cmd, Duration::from_millis(60), 1024, input.into())
            .ok()?;
    if matches.code != 0 || !matches.stderr.is_empty() {
        return None;
    }
    let paths: Vec<_> = std::str::from_utf8(&matches.stdout)
        .ok()?
        .split_terminator('\0')
        .collect();
    if !(2..=4).contains(&paths.len()) {
        return None;
    }
    let dir = std::fs::File::open(root).ok()?;
    let mut files = BTreeMap::new();
    for &path in &paths {
        if !eligible.contains(&path) {
            return None;
        }
        files.insert(
            path,
            crate::navigation::read_bounded(&dir, path, 16384).ok()?,
        );
    }
    // Verify the whole sample against HEAD and the index before parsing.
    if !safe(&super::verified_files(
        root,
        &paths,
        Some(head),
        Some(&files),
    )?) {
        return None;
    }
    let until = std::time::Instant::now() + Duration::from_millis(90);
    let mut picks = Vec::new();
    for (path, src) in files {
        let budget = until.checked_duration_since(std::time::Instant::now())?;
        picks.push((path.to_owned(), direct(path, &src, target, budget)?));
    }
    Some(picks)
}

fn span<'a>(src: &'a str, row: &serde_json::Value) -> Option<(usize, usize, &'a str)> {
    let range = &row["range"]["byteOffset"];
    let start = usize::try_from(range["start"].as_u64()?).ok()?;
    let end = usize::try_from(range["end"].as_u64()?).ok()?;
    let text = src.get(start..end)?;
    (text == row["text"].as_str()?).then_some((start, end, text))
}

fn select(path: &str, src: &str, target: &str, rows: &str) -> Option<Plan> {
    let mut defs = BTreeMap::new();
    let mut nested = BTreeSet::new();
    let mut calls = Vec::new();
    let mut others = BTreeSet::new();
    for line in rows.lines() {
        let row: serde_json::Value = serde_json::from_str(line).ok()?;
        let (start, end, text) = span(src, &row)?;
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
    fn only_direct_invocations_qualify() {
        if executable().is_none() {
            return;
        }
        for (p, src) in [
            ("a.py", "def f(): return charge() + obj.quote()"),
            ("a.rs", "fn f(){ charge(); obj.quote(); }"),
            ("a.ts", "function f(){ charge(); obj.quote(); }"),
            ("a.go", "package a\nfunc f(){ charge(); obj.quote() }"),
        ] {
            assert_eq!(direct(p, src, "charge", Duration::from_secs(1)), Some(true));
            assert_eq!(direct(p, src, "quote", Duration::from_secs(1)), Some(false));
        }
    }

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
