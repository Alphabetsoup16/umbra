//! Bounded source scan. Never follow links or invoke a project parser.
use crate::{
    Result,
    store::{excluded, git, simple},
};
use regex_lite::Regex;
use rustix::fs::{Mode, OFlags, openat};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::Read,
    path::Path,
    sync::LazyLock,
};
const SOURCE: &str =
    "c cc cpp cxx h hh hpp hxx m mm metal swift py pyi js jsx ts tsx mjs cjs go rs java kt rb sh";
const KINDS: [&str; 4] = ["definition", "call", "declaration", "reference"];
pub(crate) const STOP: &str = "a an and are do does find for from how i in is it me of on or other show similar that the this to use uses what where which with";
pub fn source(name: &str) -> bool {
    SOURCE
        .split_whitespace()
        .any(|s| Some(s) == name.rsplit('.').next())
}
pub fn read(root: &File, path: &str) -> Result<String> {
    read_bounded(root, path, 512 * 1024)
}

pub(crate) fn read_bounded(root: &File, path: &str, cap: u64) -> Result<String> {
    let mut dir = root.try_clone()?;
    let mut parts = path.split('/').peekable();
    let base = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    while let Some(part) = parts.next() {
        if matches!(part, "" | "." | "..") {
            return Err("path".into());
        }
        let extra = if parts.peek().is_some() {
            OFlags::DIRECTORY
        } else {
            OFlags::NONBLOCK
        };
        dir = openat(&dir, part, base | extra, Mode::empty())?.into();
    }
    let meta = dir.metadata()?;
    if !meta.is_file() || meta.len() > cap {
        return Err("file".into());
    }
    let mut text = String::new();
    dir.take(cap + 1).read_to_string(&mut text)?;
    if text.len() as u64 != meta.len() || text.contains('\0') {
        return Err("text".into());
    }
    Ok(text)
}
pub fn index(root: &Path, scope: &str, docs: bool) -> Result<(usize, Vec<String>)> {
    let raw = git(root, &["ls-files", "--stage", "-z"])?;
    let mut count = 0;
    let mut paths = vec![];
    for row in raw.split_terminator('\0') {
        count += 1;
        let (meta, p) = row.split_once('\t').ok_or("index")?;
        let lower = p.to_ascii_lowercase();
        let doc = docs
            && "ini toml cfg md txt cmake yaml yml"
                .split_whitespace()
                .any(|s| Some(s) == lower.rsplit('.').next());
        if (meta.starts_with("100644 ") || meta.starts_with("100755 "))
            && meta.ends_with(" 0")
            && p.len() <= 220
            && simple(p)
            && !excluded(p)
            && lower.contains(scope)
            && (doc || source(&lower))
        {
            paths.push(p.to_owned());
        }
    }
    Ok((count, paths))
}
macro_rules! re {
    ($name:ident,$pat:literal) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}
re!(
    DEFINITION,
    r"\b(?:def|class|struct|enum|interface|type|trait|fn|func|function|let|var|const|define)\s+$"
);
re!(
    BLOCK,
    r"^\([^;{}]*?\)\s*(?:const\s*)?(?:noexcept\s*)?(?:override\s*)?\{"
);
re!(
    HEADER,
    r"^(?:(?:pub|async|export)\s+)*(def|fn|func|function)\s+([a-zA-Z_]\w*)\b"
);
re!(CONTROL, r"\b(?:if|while|for)\b");
re!(DECL, r"^\s*[\w:<>*&]+(?:\s+[\w:<>*&]+)*\s+[*&]*$");
re!(RETURN, r"^\s*(return|throw)\b");
re!(TEST, r"(?i)(?:^|[./_-])tests?(?:[./_-]|$)|\.spec\.");
re!(IDENT, r"[A-Za-z_$][\w$]*");
re!(
    C_MASK,
    r#""(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|//[^\n]*|/\*[\s\S]*?(?:\*/|\z)|`[^`]*`"#
);
re!(
    PY_MASK,
    r####""""[\s\S]*?"""|'''[\s\S]*?'''|"(?:\\.|[^"\\\n])*"|'(?:\\.|[^'\\\n])*'|#[^\n]*"####
);
// A Rust lifetime or loop label is not the start of a quoted string.
re!(
    RUST_MASK,
    r#""(?:\\.|[^"\\\n])*"|'(?:[^'\\\n]|\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F_]+\}|.))'|//[^\n]*|/\*[\s\S]*?(?:\*/|\z)"#
);
pub(crate) fn mask(path: &str, text: &str) -> String {
    let re = if path.ends_with(".rs") {
        &RUST_MASK
    } else if matches!(path.rsplit('.').next(), Some("py" | "pyi" | "sh" | "rb")) {
        &PY_MASK
    } else {
        &C_MASK
    };
    let mut out = String::with_capacity(text.len());
    let mut end = 0;
    for m in re.find_iter(text) {
        out.push_str(&text[end..m.start()]);
        out.push(' ');
        out.extend(m.as_str().chars().filter(|c| *c == '\n'));
        end = m.end();
    }
    out.push_str(&text[end..]);
    out
}
// A lexical location is a navigation lead, never a verified dependency graph.
pub(crate) fn unique_function(path: &str, text: &str, name: &str) -> Option<usize> {
    Functions::new(path, text).line(name)
}

// Index each masked header once, keeping ambiguous names unresolved.
pub(crate) struct Functions<'a> {
    text: &'a str,
    code: String,
    rows: BTreeMap<String, Option<usize>>,
}

impl<'a> Functions<'a> {
    pub(crate) fn new(path: &str, text: &'a str) -> Self {
        let code = mask(path, text);
        let kind = match path.rsplit('.').next() {
            Some("go") => "func",
            Some("ts") => "function",
            Some("rs") => "fn",
            _ => "",
        };
        let mut rows = BTreeMap::new();
        for (i, line) in code.lines().enumerate() {
            let Some(cap) = HEADER.captures(line) else {
                continue;
            };
            if &cap[1] != kind {
                continue;
            }
            let tail = &line[cap.get(2).unwrap().end()..];
            let valid = tail.trim_start().starts_with('(') && tail.contains('{');
            rows.entry(cap[2].to_owned())
                .and_modify(|row| *row = None)
                .or_insert(valid.then_some(i + 1));
        }
        Self { text, code, rows }
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &str> {
        self.rows.keys().map(String::as_str)
    }
    pub(crate) fn line(&self, name: &str) -> Option<usize> {
        *self.rows.get(name)?
    }

    // Masking preserves rows, not offsets. Return only whole original lines.
    pub(crate) fn window(&self, name: &str) -> Option<&'a str> {
        let start = self.line(name)? - 1;
        let code = &self.code;
        let text = self.text;
        let mut lines = code.lines().skip(start);
        let header = lines.next()?;
        let (signature, body) = header.split_once('{')?;
        if !signature.contains(')') || signature.contains([';', '=']) {
            return None;
        }
        let mut depth = 1usize;
        for (row, line) in std::iter::once(body).chain(lines).enumerate() {
            for (col, byte) in line.bytes().enumerate() {
                match byte {
                    b'{' => depth += 1,
                    b'}' => depth -= 1,
                    _ => continue,
                }
                if depth == 0 {
                    if !line[col + 1..].trim().is_empty() {
                        return None;
                    }
                    let mut original = text.split_inclusive('\n');
                    let offset: usize = original.by_ref().take(start).map(str::len).sum();
                    let len: usize = original.take(row + 1).map(str::len).sum();
                    return text.get(offset..offset + len);
                }
            }
        }
        None
    }
}

fn classify(before: &str, after: &str) -> usize {
    let b = &before[before.ceil_char_boundary(before.len().saturating_sub(180))..];
    let b = b.rsplit('\n').next().unwrap_or_default();
    let a = after[..after.floor_char_boundary(after.len().min(400))].trim_start();
    if DEFINITION.is_match(b) {
        0
    } else if !a.starts_with('(') {
        3
    } else if BLOCK.is_match(a) && !CONTROL.is_match(b) {
        0
    } else if !RETURN.is_match(b) && DECL.is_match(b) {
        2
    } else {
        1
    }
}
pub(crate) type Terms = BTreeSet<String>;
pub(crate) fn words(s: &str) -> Terms {
    let bytes = s.as_bytes();
    let mut expanded = String::new();
    for (i, &b) in bytes.iter().enumerate() {
        if b.is_ascii_uppercase()
            && i > 0
            && (bytes[i - 1].is_ascii_lowercase()
                || bytes[i - 1].is_ascii_digit()
                || bytes[i - 1].is_ascii_uppercase()
                    && bytes.get(i + 1).is_some_and(u8::is_ascii_lowercase))
        {
            expanded.push(' ');
        }
        expanded.push(char::from(b.to_ascii_lowercase()));
    }
    expanded
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty() && !STOP.split_whitespace().any(|t| t == *w))
        .map(|w| {
            if w.len() > 4 && !w.ends_with("ss") {
                w.strip_suffix('s').unwrap_or(w)
            } else {
                w
            }
        })
        .map(str::to_owned)
        .collect()
}
fn ranked(
    path: &str,
    code: &str,
    query: &str,
    terms: &Terms,
    similar: bool,
) -> Option<(i32, usize, &'static str)> {
    let context = terms & &words(path);
    let mut best = None;
    let penalty = if TEST.is_match(path) { 3 } else { 0 };
    for (i, line) in code.lines().enumerate() {
        if line.len() > 4096 {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if !terms.iter().any(|s| lower.contains(s)) {
            continue;
        }
        for m in IDENT.find_iter(line) {
            let hit = terms & &words(m.as_str());
            if hit.is_empty() {
                continue;
            }
            let kind = classify(&line[..m.start()], &line[m.end()..]);
            let bonus = if !m.as_str().eq_ignore_ascii_case(query) {
                0
            } else if similar {
                -20
            } else {
                12
            };
            let score = (10 * hit.union(&context).count() + 5 * hit.len() + context.len()) as i32
                + [6, 2, 0, 0][kind]
                + bonus
                - penalty;
            if best.is_none_or(|(n, _, _)| score > n) {
                best = Some((score, i + 1, KINDS[kind]));
            }
        }
    }
    best.or_else(|| (context == *terms).then_some((5 * terms.len() as i32, 1, "filename")))
}

mod discovery;

#[derive(Default)]
struct Locations {
    counts: BTreeMap<&'static str, usize>,
    hits: [Vec<Value>; 4],
}

impl Locations {
    fn finish(self, limit: usize) -> Value {
        let truncated = self.counts.values().sum::<usize>() > limit;
        let matches: Vec<_> = self.hits.into_iter().flatten().take(limit).collect();
        json!({"matches":matches,"truncated":truncated,"counts":self.counts})
    }
}

pub fn scan(opts: &[&str], rank: bool) -> Result<Value> {
    scan_at(Path::new("."), opts, rank, None)
}
pub fn scan_at(
    cwd: &Path,
    opts: &[&str],
    rank: bool,
    deadline: Option<std::time::Instant>,
) -> Result<Value> {
    scan_inner(cwd, opts, rank, deadline, false)
}

pub(crate) fn shadow_symbols(opts: &[&str]) -> Result<Value> {
    scan_inner(Path::new("."), opts, false, None, true)
}

fn scan_inner(
    cwd: &Path,
    opts: &[&str],
    rank: bool,
    deadline: Option<std::time::Instant>,
    shadow: bool,
) -> Result<Value> {
    let mut args = opts.iter().copied();
    let mut limit = if rank { 6 } else { 16 };
    let mut scope = String::new();
    let mut queries = Vec::new();
    let mut similar = false;
    while let Some(arg) = args.next() {
        match arg {
            "--limit" => limit = args.next().ok_or("limit")?.parse::<usize>()?,
            "--path" => scope = args.next().ok_or("scope")?.to_ascii_lowercase(),
            "--similar" if rank => similar = true,
            "--" if queries.is_empty() && args.len() == 1 => {
                queries.extend(args);
                break;
            }
            s if !s.starts_with('-') && queries.len() < if rank { 1 } else { 8 } => queries.push(s),
            _ => return Err("other options".into()),
        }
    }
    let q = *queries.first().ok_or("query")?;
    if !q.is_ascii()
        || q.is_empty()
        || q.len() > 240
        || scope.len() > 160
        || !simple(&scope)
        || scope.starts_with('/')
        || scope.split('/').any(|p| p.starts_with('.'))
        || limit == 0
        || limit > if rank { 20 } else { 25 }
    {
        return Err("invalid query".into());
    }
    let terms = words(q);
    if rank {
        if !(1..=16).contains(&terms.len()) {
            return Err("query terms".into());
        }
        similar |= q
            .split_whitespace()
            .any(|t| t.eq_ignore_ascii_case("similar"));
    }
    let mut locations = BTreeMap::new();
    if !rank {
        for &name in &queries {
            if name.is_empty()
                || name.len() > 100
                || name.starts_with(|c: char| c.is_ascii_digit())
                || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || locations.insert(name, Locations::default()).is_some()
            {
                return Err("expected one to eight distinct identifiers".into());
            }
        }
    }
    let root = git(cwd, &["rev-parse", "--show-toplevel"])?;
    let identity = (shadow && queries.len() == 1)
        .then(|| crate::store::Scope::at(Path::new(&root)).ok())
        .flatten();
    let (tracked, mut paths) = index(Path::new(&root), &scope, false)?;
    if rank {
        paths.sort_by_cached_key(|p| std::cmp::Reverse(terms.intersection(&words(p)).count()));
    }
    let dir = File::open(root)?;
    let mut skipped_paths = vec![];
    let (mut scanned, mut skipped, mut size) = (0, 0, 0);
    let mut scores = vec![];
    let pattern = if rank {
        None
    } else {
        Some(Regex::new(&format!(r"\b(?:{})\b", queries.join("|")))?)
    };
    let mut trial = identity.as_ref().map(|_| discovery::Trial::default());
    for (index, p) in paths.iter().enumerate() {
        if deadline.is_some_and(|d| std::time::Instant::now() >= d)
            || scanned + skipped >= 4000
            || size >= 32 * 1024 * 1024
        {
            break;
        }
        let Ok(text) = read(&dir, p) else {
            skipped += 1;
            if skipped_paths.len() < 4 {
                skipped_paths.push(p);
            }
            continue;
        };
        scanned += 1;
        size += text.len();
        let needed = rank || queries.iter().any(|name| text.contains(name));
        let observe = trial.as_mut().is_some_and(|t| t.active(size, p, &text));
        if !needed && !observe {
            continue;
        }
        let code = mask(p, &text);
        if observe && let Some(t) = trial.as_mut() {
            t.observe(index, p, &code, q);
        }
        if !needed {
            continue;
        }
        if let Some(re) = &pattern {
            let (mut line, mut end) = (1, 0);
            for m in re.find_iter(&code) {
                line += code[end..m.start()].matches('\n').count();
                end = m.end();
                let k = classify(&code[..m.start()], &code[end..]);
                let Locations { counts, hits } =
                    locations.get_mut(m.as_str()).ok_or("identifier")?;
                *counts.entry(KINDS[k]).or_default() += 1;
                if hits[k].len() < limit {
                    hits[k].push(json!({"path":p,"line":line,"kind":KINDS[k]}));
                }
            }
        } else if let Some((score, line, kind)) = ranked(p, &code, q, &terms, similar) {
            scores.push((std::cmp::Reverse(score), p, line, kind));
        }
    }
    let mut result = json!({"tracked_entries":tracked,"eligible":paths.len(),"scanned":scanned,"skipped":skipped,
        "skipped_examples":skipped_paths,"partial":scanned<paths.len()});
    if rank {
        scores.sort_unstable();
        result["truncated"] = json!(scores.len() > limit);
        result["matches"]=Value::Array(scores.into_iter().take(limit).map(|(_,p,line,kind)|json!({"path":p,"line":line,"kind":kind,"test":TEST.is_match(p)})).collect());
        result["scope"] = json!(
            "Ranked lexical candidates, one per tracked source file. Verify current lines. Similarity uses shared identifier and path terms."
        );
    } else {
        if locations.len() == 1 {
            let mut one = locations.remove(q).ok_or("query")?.finish(limit);
            result
                .as_object_mut()
                .ok_or("result")?
                .append(one.as_object_mut().ok_or("locations")?);
        } else {
            result["symbols"] = Value::Object(
                locations
                    .into_iter()
                    .map(|(name, loc)| (name.to_owned(), loc.finish(limit)))
                    .collect(),
            );
        }
        result["scope"] = json!(
            "Lexical candidates only. Verify hits with repo_evidence. Skipped files exceed 512 KiB or failed safe text checks. Do not reopen them. Report gaps. No overload or dynamic dispatch resolution."
        );
    }
    if let (Some(t), Some(id)) = (trial, identity)
        && scanned == paths.len()
        && skipped == 0
        && result["counts"]["definition"] == 1
        && let Some(packet) = t.packet(&paths, q, &scope, &id)
    {
        result["shadow_evidence"] = packet;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lexical_location_preserves_lines_and_rejects_ambiguity() {
        let source = "/*\nfunc Read() {}\n*/\nfunc Read() {}\n";
        assert_eq!(unique_function("read.go", source, "Read"), Some(4));
        assert_eq!(unique_function("read.rs", source, "Read"), None);
        assert_eq!(unique_function("read.go", &source.repeat(2), "Read"), None);
        assert_eq!(unique_function("read.go", source, "Re"), None);
        assert_eq!(
            unique_function("a.ts", "function read(): number;", "read"),
            None
        );
    }

    #[test]
    fn classification_never_splits_a_multibyte_character() {
        let before = format!("{} fn ", "界".repeat(61));
        let after = format!("(){}", "界".repeat(151));
        assert_eq!(classify(&before, &after), 0);
        assert_eq!(classify("return ", &after), 1);
    }
    #[test]
    fn comments_and_literals() {
        for (file, src) in [
            ("x.py", "\"\"\"ignored\nignored\"\"\"\n# ignored\ncall()"),
            ("x.rs", "/*ignored\nignored*/\n//ignored\ncall()"),
            ("x.js", "`ignored\nignored`\n'ignored'\ncall()"),
        ] {
            let clean = mask(file, src);
            assert!(!clean.contains("ignored"));
            assert_eq!(clean.lines().nth(3), Some("call()"));
        }
    }
    #[test]
    fn path_terms_and_kinds() {
        assert_eq!(
            words("HTTPServer_parseInvoices"),
            words("http server parse invoice")
        );
        assert_eq!(classify("fn ", "(x)"), 0);
        assert_eq!(classify("return ", "(x)"), 1);
        assert_eq!(classify("int ", "(int);"), 2);
        assert_eq!(classify("let a = ", ";"), 3);
        for path in [
            ".git/config",
            "foo/passwords.py",
            "vendor/x.py",
            "a/generated/test.py",
            "src/foo.min.js",
        ] {
            assert!(excluded(path));
        }
    }
}
