//! Disposable lexical experiment. Store only definition offsets and a bounded call list.
use super::*;
use crate::store::Scope;
use sha2::{Digest, Sha256};

const MAX_BYTES: usize = 2 * 1024 * 1024;
const MAX_DEFS: usize = 4096;
const MAX_CALLS: usize = 7;
const MAX_BODY: usize = 4096;

re!(
    HEADER,
    r"^(?:(?:pub|async|export)\s+)*(def|fn|func|function)\s+([a-zA-Z_]\w*)\b"
);
re!(SCOPE, r"\b(?:def|class|lambda|import|global|nonlocal)\b");
re!(CALL, r"\b([a-zA-Z_]\w*)\s*\(");

#[derive(Default)]
pub(super) struct Trial {
    definitions: BTreeMap<String, Option<(usize, usize)>>,
    calls: Option<Vec<String>>,
    exhausted: bool,
    snapshot: Sha256,
}

fn language(path: &str) -> Option<&'static str> {
    match path.rsplit_once('.')?.1 {
        "py" => Some("def"),
        "rs" => Some("fn"),
        "go" => Some("func"),
        "js" | "mjs" | "cjs" => Some("function"),
        _ => None,
    }
}

// Candidate names only. Python blocks stop at dedent, braces at the first close.
fn direct(code: &str, python: bool, root: &str) -> Option<Vec<String>> {
    let (signature, tail) = code.split_once(')')?;
    if !signature.is_ascii()
        || signature.len() > 256
        || signature.contains('\n')
        || signature.matches('(').count() != 1
    {
        return None;
    }
    let mut body = String::new();
    if python {
        let rest = tail.trim_start_matches([' ', '\t']).strip_prefix(':')?;
        for (i, line) in rest.lines().enumerate() {
            if i > 0 && !line.is_empty() && !line.starts_with([' ', '\t']) {
                break;
            }
            if body.len() + line.len() >= MAX_BODY {
                return None;
            }
            body.push_str(line);
            body.push('\n');
        }
    } else {
        let (result, rest) = tail.split_once('{')?;
        if result.contains('\n') || result.len() > 100 {
            return None;
        }
        let (block, _) = rest.split_once('}')?;
        if block.contains('{') || block.len() > MAX_BODY {
            return None;
        }
        body.push_str(block);
    }
    // Reject new lexical scopes. Keep brace languages to simple expressions.
    let body = body.trim().strip_suffix(';').unwrap_or(body.trim());
    if !body.is_ascii()
        || SCOPE.is_match(body)
        || (!python
            && body.contains([
                '=', '[', ']', ';', '!', ':', '.', '?', '$', '\n', '@', '#', '`',
            ]))
    {
        return None;
    }
    let mut depth = 0;
    for (i, byte) in body.bytes().enumerate() {
        match byte {
            b'(' if body[..i].trim_end().ends_with(')') => return None,
            b'(' => depth += 1,
            b')' if depth == 0 => return None,
            b')' => depth -= 1,
            _ => (),
        }
    }
    if depth != 0 {
        return None;
    }
    let mut names = Vec::new();
    for cap in CALL.captures_iter(body) {
        let id = cap.get(1)?;
        let name = id.as_str();
        if body[..id.start()].trim_end().ends_with('.') {
            continue;
        }
        if name == root
            || name.len() > 100
            || matches!(
                name,
                "if" | "for" | "while" | "match" | "return" | "switch" | "catch" | "super" | "new"
            )
            || IDENT.find_iter(signature).any(|m| m.as_str() == name)
        {
            return None;
        }
        // A name also used as a value or binding is too ambiguous here.
        if !names.iter().any(|v| v == name) {
            if IDENT
                .find_iter(body)
                .any(|m| m.as_str() == name && !body[m.end()..].trim_start().starts_with('('))
            {
                return None;
            }
            if names.len() == MAX_CALLS {
                return None;
            }
            names.push(name.to_owned());
        }
    }
    (!names.is_empty()).then_some(names)
}

impl Trial {
    // Commit to all scanned files, including ones with no current hit.
    // Reusing a result requires a new matching scan. Never persist this state.
    pub(super) fn active(&mut self, size: usize, path: &str, text: &str) -> bool {
        self.exhausted |= size > MAX_BYTES;
        if self.exhausted {
            return false;
        }
        for field in [path, text] {
            self.snapshot.update((field.len() as u64).to_be_bytes());
            self.snapshot.update(field.as_bytes());
        }
        language(path).is_some()
    }

    pub(super) fn packet(
        self,
        paths: &[String],
        name: &str,
        filter: &str,
        scope: &Scope,
    ) -> Option<Value> {
        let mut digest = self.snapshot.clone();
        let offers = self.finish(paths, name, false);
        if offers.as_array()?.is_empty() || Scope::at(&scope.root).ok().as_ref() != Some(scope) {
            return None;
        }
        let binding = json!([
            "umbra.symbol.v1",
            scope.project,
            scope.tree,
            scope.branch,
            scope.head,
            filter,
            name,
            offers
        ]);
        digest.update(binding.to_string());
        Some(json!({"version":1,"receipt":format!("{:x}",digest.finalize()),"locations":offers}))
    }

    pub(super) fn observe(&mut self, file: usize, path: &str, code: &str, root: &str) {
        let Some(kind) = language(path) else {
            return;
        };
        let mut offset = 0;
        for (i, line) in code.split_inclusive('\n').enumerate() {
            let start = offset;
            offset += line.len();
            if !line.contains(kind) {
                continue;
            }
            let Some(parts) = HEADER.captures(line.trim_start()) else {
                continue;
            };
            if &parts[1] != kind {
                continue;
            }
            let name = &parts[2];
            if self.definitions.len() >= MAX_DEFS || name.len() > 100 {
                self.exhausted = true;
                return;
            }
            let top = line.trim_start() == line;
            let entry = self
                .definitions
                .entry(name.to_owned())
                .and_modify(|v| *v = None)
                .or_insert(top.then_some((file, i + 1)));
            if name == root && entry.is_some() {
                self.calls = direct(&code[start..], kind == "def", root);
            }
        }
    }

    pub(super) fn finish(self, paths: &[String], root: &str, partial: bool) -> Value {
        let abstain = json!([]);
        if partial || self.exhausted {
            return abstain;
        }
        let Some(Some((owner, _))) = self.definitions.get(root) else {
            return abstain;
        };
        let mut result = Vec::new();
        let mut external = false;
        let mut cross_file = false;
        for name in self.calls.unwrap_or_default() {
            if !self.definitions.contains_key(&name) && language(&paths[*owner]) == Some("def") {
                external = true;
                continue;
            }
            let Some(Some((idx, line))) = self.definitions.get(&name) else {
                return abstain;
            };
            if language(&paths[*owner]) != language(&paths[*idx]) {
                return abstain;
            }
            cross_file |= idx != owner;
            result.push(json!({"name":name,"path":paths[*idx],"line":line}));
        }
        // With unresolved names, report only unambiguous same-module candidates.
        if external && cross_file {
            return abstain;
        }
        Value::Array(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn trial(body: &str, extra: &str) -> Value {
        let paths = vec!["first.py".to_owned(), "entry.py".to_owned()];
        let mut t = Trial::default();
        t.observe(
            0,
            &paths[0],
            &format!("def a(): pass\ndef b(): pass\n{extra}"),
            "entry",
        );
        let code = mask("entry.py", body);
        t.observe(1, &paths[1], &code, "entry");
        t.finish(&paths, "entry", false)
    }
    #[test]
    fn only_direct_unique_calls_inside_the_definition() {
        let src =
            "def entry():\n    # decoy()\n    return b(a()) + b()\ndef after(): return decoy()";
        assert_eq!(
            trial(src, ""),
            json!([{"name":"b","path":"first.py","line":2},{"name":"a","path":"first.py","line":1}])
        );
        for extra in ["def a(): pass", "def entry(): pass", "    def b(): pass"] {
            assert_eq!(trial(src, extra), json!([]));
        }
    }
    #[test]
    fn ambiguity_is_not_partial_credit() {
        for src in [
            "def entry(): return a()+missing()",
            "def entry(): return x.a()",
            "def entry(): return a()+entry()",
            "def entry(a): return a()",
            "def entry(): return 'a()'",
            "def entry():\n    def nested(): return a()",
            "def entry():\n    a=b\n    return a()",
            "def entry(): return a()()",
            "def entry(): return a() (2)",
            "def entry(): return a(",
        ] {
            assert_eq!(trial(src, ""), json!([]), "{src}");
        }
        assert!(
            direct(
                "fn entry(){a()+b()+c()+d()+e()+f()+g()+h()}",
                false,
                "entry"
            )
            .is_none()
        );
    }
    #[test]
    fn same_module_candidates_ignore_methods_and_external_helpers() {
        let mut t = Trial::default();
        t.observe(0,"unit.py","def local(x): return x\ndef root(x):\n    if x:\n        return local(len(x)) + x.other()\n    return 0","root");
        assert_eq!(
            t.finish(&["unit.py".into()], "root", false),
            json!([{"name":"local","path":"unit.py","line":1}])
        );
    }

    #[test]
    fn incomplete_or_oversized_scans_discard_every_candidate() {
        for partial in [false, true] {
            let mut t = Trial::default();
            t.observe(0, "a.py", "def entry(): return a()\ndef a(): pass", "entry");
            if !partial {
                assert!(!t.active(MAX_BYTES + 1, "a.py", ""));
            }
            assert_eq!(t.finish(&["a.py".to_owned()], "entry", partial), json!([]));
        }
    }
}
