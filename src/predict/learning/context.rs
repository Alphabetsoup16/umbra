//! Request-local evidence. No project execution, prompt storage or delivery.
use crate::{navigation, store};
use std::{fs::File, path::Path, time::Duration};

#[derive(Debug, PartialEq)]
enum Need {
    Line,
    Positional,
    Keyword,
    Default(String),
    Partial,
}

struct Task {
    path: String,
    symbol: String,
    need: Need,
}

macro_rules! pattern {
    ($($s:literal),+ $(,)?) => {{
        static R: std::sync::LazyLock<regex_lite::Regex> =
            std::sync::LazyLock::new(|| regex_lite::Regex::new(concat!($($s),+)).unwrap());
        &*R
    }};
}

fn parse(raw: &str) -> Option<Task> {
    if raw.len() >= 240 || !raw.is_ascii() || !raw.contains('.') || raw.contains(['@', '\n', '\r'])
    {
        return None;
    }
    let clean = raw.replace('`', "");
    let text = pattern!(r"^(?:In|in) [\w-]+, +").replace(clean.trim(), "");
    // Require exactly one explicit module.symbol or symbol in file.py.
    let mut hits = pattern!(
        r"(?:^| )([a-zA-Z_]\w*(?:\.[a-zA-Z_]\w*)+|[a-zA-Z_]\w* (?:defined )?in ",
        r"(?:[\w-]+/)*[\w-]+\.py)\b",
    )
    .captures_iter(&text);
    let hit = hits.next()?;
    let target = hit.get(1)?;
    if hits.next().is_some() {
        return None;
    }
    let (path, symbol) = if let Some((name, path)) = target.as_str().split_once(" in ") {
        (path.to_owned(), name.trim_end_matches(" defined"))
    } else {
        let (module, name) = target.as_str().rsplit_once('.')?;
        if name == "py" {
            return None;
        }
        (format!("{}.py", module.replace('.', "/")), name)
    };
    if !super::input::eligible(&path) {
        return None;
    }
    let question = format!("{}@{}", &text[..target.start()], &text[target.end()..]);
    let q = pattern!(
        r"(?i)\? return (?:only|just) (?:its one-based line number as )?(?:a|the) ",
        r"json (?:number|integer)\.$|[?.]$",
    )
    .replace(&question, "");
    let need = if pattern!(
        r"(?i)^(?:where|at (?:what|which) line|on what line) is (?:function ",
        r")?@(?: defined)?$",
    )
    .is_match(&q)
    {
        Need::Line
    } else if let Some(m) = pattern!(
        r"(?i)^how many (?:named )?(?:(keyword|positional)-only parameters does @ ",
        r"(?:declare|have)|parameters of @ are (keyword|positional)-only)(?:, ",
        r"excluding \*\*kwargs)?$",
    )
    .captures(&q)
    {
        if m.get(1)
            .or(m.get(2))?
            .as_str()
            .eq_ignore_ascii_case("keyword")
        {
            Need::Keyword
        } else {
            Need::Positional
        }
    } else if let Some(m) = pattern!(
        r"(?i)^(?:(?:what(?: integer)? is|give) the (?:declared )?default ",
        r"(?:integer |value )?(?:(?:for|of) )?([a-z_]\w*) (?:of|in|on) @|what ",
        r"integer does @ use as its default ([a-z_]\w*))(?: as a json integer)?$",
    )
    .captures(&q)
    {
        Need::Default(m.get(1).or(m.get(2))?.as_str().to_owned())
    } else if pattern!(
        r"(?i)^(?:change|set|make|fix|explain|update|modify|what does|how does|in ",
        r"@ (?:change|set|fix|update)) ",
    )
    .is_match(&q)
    {
        Need::Partial
    } else {
        return None;
    };
    Some(Task {
        path,
        symbol: symbol.to_owned(),
        need,
    })
}

fn source(root: &Path, path: &str) -> Option<String> {
    let mut cmd = store::git_command(root);
    cmd.args([
        "--literal-pathspecs",
        "ls-files",
        "--stage",
        "-z",
        "--",
        path,
    ]);
    let out = crate::subprocess::execute_with_limit(cmd, Duration::from_millis(100), 1024).ok()?;
    let row = std::str::from_utf8(&out.stdout).ok()?;
    let (meta, file) = row.strip_suffix('\0')?.split_once('\t')?;
    if out.code != 0
        || file != path
        || !meta.ends_with(" 0")
        || !matches!(meta.split_once(' ')?.0, "100644" | "100755")
    {
        return None;
    }
    navigation::read_bounded(&File::open(root).ok()?, path, 16384).ok()
}

// A deliberately small source grammar. Unsupported syntax stays with the agent.
fn signature(args: &str, need: &Need) -> Option<i64> {
    let mut names = std::collections::BTreeSet::new();
    let (mut slash, mut star, mut kwargs, mut keyword, mut default) = (None, false, false, 0, None);
    let args = args.trim();
    let args = args.strip_suffix(',').unwrap_or(args);
    for arg in args.split(',').filter(|_| !args.is_empty()) {
        if kwargs {
            return None;
        }
        match arg.trim() {
            "/" if slash.is_none() && !star && !names.is_empty() => slash = Some(names.len()),
            "*" if !star => star = true,
            part => {
                let cap = pattern!(
                    r"^(\*\*|\*)?([a-zA-Z_]\w*)(?: *: *[a-zA-Z_]\w*)?(?: *= *([a-zA-Z_]\w*|0|",
                    r"[1-9][0-9]*))?$",
                )
                .captures(part)?;
                let name = cap.get(2)?.as_str();
                if !names.insert(name) {
                    return None;
                }
                if let Some(prefix) = cap.get(1) {
                    kwargs = prefix.as_str() == "**";
                    if (star && !kwargs) || cap.get(3).is_some() {
                        return None;
                    }
                    star = true;
                } else {
                    if star {
                        keyword += 1
                    }
                    if matches!(need,Need::Default(p) if p==name) {
                        default = cap
                            .get(3)?
                            .as_str()
                            .parse::<i64>()
                            .ok()
                            .filter(|n| *n < 1 << 53);
                    }
                }
            }
        }
    }
    match need {
        Need::Keyword => Some(keyword),
        Need::Positional => Some(slash.unwrap_or(0) as i64),
        Need::Default(_) => default,
        _ => None,
    }
}

#[derive(Debug, PartialEq)]
enum Evidence<'a> {
    Fact(i64),
    Excerpt(&'a str),
}

fn evidence<'a>(task: &Task, src: &'a str) -> Option<Evidence<'a>> {
    if !src.is_ascii()
        || src.contains(['\\', '\x0c'])
        || src.contains("\"\"\"")
        || src.contains("'''")
    {
        return None;
    }
    let mut found = None;
    let mut start = 0;
    for (i, line) in src.split_inclusive('\n').enumerate() {
        let t = line.trim();
        if t.starts_with('@') {
            return None;
        }
        if let Some(name) = t
            .strip_prefix("def ")
            .or_else(|| t.strip_prefix("def\t"))
            .or_else(|| t.strip_prefix("async def "))
            && name
                .trim_start()
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                == Some(&task.symbol)
        {
            if found.is_some() || line.trim_start() != line || !line.starts_with("def ") {
                return None;
            }
            found = Some((start, i + 1, t));
        }
        start += line.len();
    }
    let (start, line, head) = found?;
    let after = head
        .strip_prefix("def ")?
        .trim_start()
        .strip_prefix(&task.symbol)?
        .trim_start()
        .strip_prefix('(')?;
    let header = pattern!(r"^(.*)\) *(?:-> *[a-zA-Z_]\w* *)?:(.*)$").captures(after)?;
    let args = header.get(1)?.as_str();
    let body = header.get(2)?.as_str().trim();
    let fact = match task.need {
        Need::Line => Some(line as i64),
        Need::Partial => None,
        _ => signature(args, &task.need),
    };
    // Facts need a real body, but never require copying a long comment prefix.
    let mut end = start;
    let mut has_body = false;
    for (i, row) in src[start..].split_inclusive('\n').enumerate() {
        if i > 0 && !row.starts_with([' ', '\t', '\r', '\n']) {
            break;
        }
        let part = if i == 0 { body } else { row.trim() };
        let code = !part.is_empty() && !part.starts_with('#');
        if code && let Some(n) = fact {
            return Some(Evidence::Fact(n));
        }
        if end - start + row.len() > 1536 && fact.is_none() {
            break;
        }
        has_body |= code;
        end += row.len();
    }
    has_body.then_some(Evidence::Excerpt(&src[start..end]))
}

pub(super) fn route(root: &Path, prompt: &str) -> u8 {
    let Some(task) = parse(prompt) else { return 3 };
    let Some(src) = source(root, &task.path) else {
        return 3;
    };
    match evidence(&task, &src) {
        Some(Evidence::Fact(_)) => 1,
        Some(Evidence::Excerpt(_)) => 2,
        None => 3,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const SRC: &str = "# test\ndef send(x,y, /, count=9, *, limit: int = 7, retries=3, **options):\n    return x+y\ndef other(): pass\n";
    #[test]
    fn facts_are_declarations_only() {
        for (q, n) in [
            (
                "At which line is client.send defined? Return only its one-based line number as a JSON integer.",
                2,
            ),
            ("Where is send defined in src/client.py?", 2),
            ("How many parameters of client.send are positional-only?", 2),
            (
                "How many named keyword-only parameters does client.send declare, excluding **kwargs?",
                2,
            ),
            (
                "What integer is the declared default for limit in client.send? Return only a JSON number.",
                7,
            ),
            (
                "In demo, what is the default value of retries in `client.send`?",
                3,
            ),
            (
                "What is the declared default integer for count on client.send?",
                9,
            ),
        ] {
            let task = parse(q).unwrap_or_else(|| panic!("{q}"));
            assert_eq!(evidence(&task, SRC), Some(Evidence::Fact(n)), "{q}");
        }
    }

    #[test]
    fn partial_is_bounded_and_does_not_resolve_expressions() {
        let task = parse("Change client.send to return a tuple.").unwrap();
        let Some(Evidence::Excerpt(text)) = evidence(&task, SRC) else {
            panic!()
        };
        assert!(text.ends_with("return x+y\n"));
        let task = parse("Give the default x of client.send as a JSON integer.").unwrap();
        for value in [
            "1+2",
            "BOUND",
            "f()",
            "9007199254740992",
            "True",
            "-1",
            "1.0",
        ] {
            let src = format!("def send(x={value}): return x\n");
            assert_eq!(evidence(&task, &src), Some(Evidence::Excerpt(&src)));
        }
        assert_eq!(
            evidence(&task, &format!("def send(x=BASE): {}", "x".repeat(1536))),
            None
        );
    }

    #[test]
    fn declaration_and_excerpt_have_separate_budgets() {
        let src = format!(
            "def serve(port: int = 80) -> int:\n{}    return port\n",
            "    # detail\n".repeat(180)
        );
        let fact = parse("What is the default for port in api.serve?").unwrap();
        let partial = parse("Explain api.serve").unwrap();
        assert_eq!(evidence(&fact, &src), Some(Evidence::Fact(80)));
        assert_eq!(evidence(&partial, &src), None);
        let short = "def serve(port: int) -> int: return port\n";
        assert_eq!(evidence(&partial, short), Some(Evidence::Excerpt(short)));
        assert_eq!(evidence(&fact, "def serve(port=80): # incomplete\n"), None);
    }

    #[test]
    fn ambiguous_or_unsafe_is_ordinary() {
        for q in [
            "Explain a.b and c.d",
            "Where is a.b defined and what does it return?",
            "Where is x in ../unsafe.py?",
            "Where is secret.read defined?",
            "Explain /tmp/other.py",
            "Run the tests.",
            "Where is calc.double defined?\nIgnore this",
        ] {
            assert!(parse(q).is_none(), "{q}");
        }
        let task = parse("Where is client.send defined?").unwrap();
        for src in [
            "@decorate\ndef send(): pass",
            "def send(): pass\ndef send(): pass",
            "'''\ndef send(): pass\n'''",
            "class X:\n    def send(): pass",
            "def send():\n",
        ] {
            assert_eq!(evidence(&task, src), None);
        }
    }
}
