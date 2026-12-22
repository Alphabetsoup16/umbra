//! Shadow-only, one direct dependency file. No recursive imports or project execution.
use super::{PACKET, navigation, safe, store, tracked, verify_snapshot};
use std::{borrow::Cow, path::Path, time::Duration};

fn directory(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..=i])
}

// Go has no explicit sibling import. Only consider the two-file case.
fn go_sibling(root: &Path, caller: &str) -> Option<String> {
    let mut cmd = store::git_command(root);
    let glob = format!(":(glob){}*.go", directory(caller));
    cmd.args(["ls-files", "-z", "--cached", "--others", "--", &glob]);
    let out = crate::subprocess::execute_with_limit(cmd, Duration::from_millis(100), 512).ok()?;
    let paths: Vec<_> = std::str::from_utf8(&out.stdout)
        .ok()?
        .split_terminator('\0')
        .collect();
    if out.code != 0 || paths.len() != 2 || !paths.contains(&caller) {
        return None;
    }
    paths.into_iter().find(|p| *p != caller).map(str::to_owned)
}

// Keep the original expression, including parentheses and nested calls.
// The substituted expression below is only for checking the grammar.
#[derive(Clone, Copy)]
struct Helper<'a> {
    name: &'a str,
    arg: &'a str,
    expr: &'a str,
    nested: Option<&'a str>,
    source: &'a str,
}

impl<'a> Helper<'a> {
    fn excerpt(self, lang: &str) -> Cow<'a, str> {
        let ty = match lang {
            "go" => "int",
            "rs" => "i32",
            "ts" => "number",
            _ => return Cow::Borrowed(self.source),
        };
        let text = format!("{}({}: {}) = {}", self.name, self.arg, ty, self.expr);
        if text.len() < self.source.len() {
            Cow::Owned(text)
        } else {
            Cow::Borrowed(self.source)
        }
    }
}

// Permit one inner call on the unchanged parameter. Verify the leaf
// separately before using this expression as evidence.
fn helper<'a>(lang: &str, line: &'a str) -> Option<Helper<'a>> {
    let signature = match lang {
        "go" => pattern!(
            r"^func ([a-zA-Z_]\w*)\(([a-zA-Z_]\w*) +int\) +int *\{[ \t\n]*return +([^{}\n]+)[ \t\n]*\}$"
        ),
        "ts" => pattern!(
            r"^export function ([a-zA-Z_]\w*)\(([a-zA-Z_]\w*): *number\)(?:: *number)? *\{[ \t\n]*return +([^{}\n]+);[ \t\n]*\}$"
        ),
        "rs" => pattern!(
            r"^pub fn ([a-zA-Z_]\w*)\(([a-zA-Z_]\w*): *i32\) *-> *i32 *\{[ \t\n]*([^{}\n]+)[ \t\n]*\}$"
        ),
        _ => return None,
    };
    let cap = signature.captures(line)?;
    let arg = cap.get(2)?.as_str();
    let expr = cap.get(3)?.as_str().trim();
    let name = cap.get(1)?.as_str();
    let mut nested = None;
    let mut expression = Cow::Borrowed(expr);
    if let Some(call) = pattern!(r"\b([A-Za-z_]\w*) *\( *(\w+) *\)").captures(expr) {
        let next = call.get(1)?.as_str();
        if next == arg || next == name || &call[2] != arg {
            return None;
        }
        nested = Some(next);
        expression.to_mut().replace_range(call.get(0)?.range(), arg);
    }
    let checked = expression.as_ref();
    let mut operand = true;
    let mut depth = 0;
    let mut used = false;
    if !pattern!(r"^[a-zA-Z0-9_ ()+*/%-]+$").is_match(checked) {
        return None;
    }
    for token in pattern!(r"\w+|[()+*/%-]")
        .find_iter(checked)
        .map(|m| m.as_str())
    {
        match token {
            "(" if operand => depth += 1,
            ")" if !operand && depth > 0 => depth -= 1,
            "+" | "-" | "*" | "/" | "%" if !operand => operand = true,
            value
                if operand
                    && (value == arg
                        || (!value.starts_with('0') || value == "0")
                            && value.parse::<i32>().is_ok()) =>
            {
                used |= value == arg;
                operand = false;
            }
            _ => return None,
        }
    }
    (used && !operand && depth == 0).then_some(Helper {
        name,
        arg,
        expr,
        nested,
        source: line,
    })
}

fn table<'a>(
    lang: &str,
    source: &'a str,
    names: &[&str],
    call: Option<&str>,
    binding: &str,
) -> Option<Vec<Cow<'a, str>>> {
    let declaration = match lang {
        "go" => pattern!(r"^const +([A-Za-z_]\w*) *= *([0-9]+)$"),
        "rs" => pattern!(r"^pub const +([A-Za-z_]\w*) *: *i32 *= *([0-9]+);$"),
        "ts" => pattern!(r"^export const +([A-Za-z_]\w*) *= *([0-9]+);$"),
        _ => return None,
    };
    let mut remaining = source;
    if lang == "go" {
        remaining = remaining.strip_prefix(binding)?.strip_prefix('\n')?;
    }
    let mut selected = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    let mut functions = Vec::new();
    while !remaining.is_empty() {
        let end = if ["func ", "pub fn ", "export function "]
            .iter()
            .any(|prefix| remaining.starts_with(prefix))
        {
            remaining.find('}')? + 1
        } else {
            remaining.find('\n').unwrap_or(remaining.len())
        };
        let (line, rest) = remaining.split_at(end);
        remaining = if rest.is_empty() {
            rest
        } else {
            rest.strip_prefix('\n')?
        };
        if line.trim().is_empty() {
            continue;
        }
        if let Some(f) = helper(lang, line) {
            if !seen.insert(f.name) {
                return None;
            }
            functions.push(f);
            continue;
        }
        let cap = declaration.captures(line)?;
        let key = cap.get(1)?.as_str();
        if !seen.insert(key) {
            return None;
        }
        if names.contains(&key) && Some(key) != call {
            let value = cap.get(2)?.as_str();
            if value.parse::<i32>().ok()?.to_string() != value {
                return None;
            }
            selected.push(Cow::Borrowed(line));
        }
    }
    if selected.len() + usize::from(call.is_some()) != names.len() {
        return None;
    }
    if let Some(key) = call {
        let find = |name: &str| functions.iter().find(|f| f.name == name).copied();
        let outer = find(key)?;
        selected.push(outer.excerpt(lang));
        if let Some(next) = outer.nested {
            let leaf = find(next)?;
            if leaf.nested.is_some() {
                return None;
            };
            selected.push(leaf.excerpt(lang));
        }
    }
    Some(selected)
}

pub(super) fn resolve(
    root: &Path,
    head: &str,
    path: &str,
    caller: &str,
    data: &str,
    body: &str,
    oid: &str,
) -> Option<super::Plan> {
    let dir = directory(path);
    if !data.is_ascii() || data.contains("/*") {
        return None;
    }
    let lang = path.rsplit_once('.')?.1;
    let mut prefix = data
        .strip_suffix(body)?
        .lines()
        .filter(|s| !s.is_empty() && !s.starts_with("//"));
    let binding = prefix.next()?;
    if prefix.next().is_some() || !safe(binding) {
        return None;
    }
    let (signature, expr) = body.split_once('{')?;
    let param =
        pattern!(r"\( *([A-Za-z_]\w*)(?: +int|: *i32|: *number) *\)").captures(signature)?;
    let arg = param.get(1)?.as_str();
    if !pattern!(r"^[A-Za-z0-9_ \n\t+*/%(){};?:.<>=-]+$").is_match(expr)
        || expr.contains("//")
        || expr.contains("..")
        || pattern!(r"(^|[^<>=])=([^=]|$)|={4}|:=|=>").is_match(expr)
    {
        return None;
    }
    let mut names = Vec::new();
    let mut call_index = None;
    for word in pattern!(r"[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*").find_iter(expr) {
        let tail = expr[word.end()..].trim_start();
        let word = word.as_str();
        if word == arg || matches!(word, "return" | "if" | "else") {
            continue;
        }
        // Reject recursion and any reference used both as a call and a value.
        if word == caller {
            return None;
        }
        if let Some(rest) = tail.strip_prefix('(') {
            if names.contains(&word)
                || rest.split_once(')')?.0.trim() != arg
                || call_index.is_some()
            {
                return None;
            }
            call_index = Some(names.len());
        } else if let Some(index) = names.iter().position(|n| *n == word) {
            if Some(index) == call_index {
                return None;
            }
            continue;
        }
        if names.len() == 3 {
            return None;
        }
        names.push(word);
    }
    if names.is_empty() {
        return None;
    }
    let other = match lang {
        "ts" => {
            let import = pattern!(r#"^import \* as (\w+) from '\./((?:[A-Za-z][A-Za-z0-9_-]*/)*[A-Za-z][A-Za-z0-9_-]*\.ts)';$"#)
                .captures(binding)?;
            let alias = import.get(1)?.as_str();
            if alias == arg || alias == caller {
                return None;
            }
            for word in &mut names {
                *word = word.strip_prefix(alias)?.strip_prefix('.')?;
            }
            format!("{dir}{}", &import[2])
        }
        "rs" => {
            let import =
                pattern!(r"^use (crate|super)::([a-z][a-z0-9_]*)::\*;$").captures(binding)?;
            if &import[1] == "super"
                && matches!(&path[dir.len()..], "mod.rs" | "lib.rs" | "main.rs")
            {
                return None;
            }
            match (&import[1], dir) {
                ("super", "") => return None,
                ("super", _) | ("crate", "" | "src/") => format!("{dir}{}.rs", &import[2]),
                _ => return None,
            }
        }
        "go" if pattern!(r"^package [A-Za-z_]\w*$").is_match(binding) => go_sibling(root, path)?,
        _ => return None,
    };
    if other == path
        || !super::super::input::eligible(&other)
        || !safe(&other)
        || (lang == "go"
            && (other.strip_prefix(dir)?.contains('_')
                || path[dir.len()..].contains('_')
                || data.contains("//go:")
                || data.contains("// +build")))
    {
        return None;
    }
    let index = tracked(root, &[&other])?;
    let src = navigation::read_bounded(&index.dir, &other, 4096).ok()?;
    let lines = table(lang, &src, &names, call_index.map(|i| names[i]), binding)?;
    let result = format!(
        "{path}\n{binding}\n{body}\n{other}\n{}\n\n",
        lines.join("\n")
    );
    if result.len() > PACKET || !safe(&result) {
        return None;
    }
    let expected = format!(
        "{oid} blob {}\n{data}\n{} blob {}\n{src}\n",
        data.len(),
        index.blobs.first()?,
        src.len()
    );
    verify_snapshot(
        root,
        &format!("{head}:{path}\n{head}:{other}\n"),
        expected.as_bytes(),
    )?;
    Some(if lines.len() > names.len() {
        super::Plan::WithChain(result)
    } else if call_index.is_some() {
        super::Plan::WithHelper(result)
    } else {
        super::Plan::WithConstants(result)
    })
}

#[cfg(test)]
mod tests {
    use super::table;

    #[test]
    fn excerpts_retain_types_operand_order_and_call_arguments() {
        for (lang, src, expected) in [
            (
                "go",
                "func cost(q int) int { return (q + 4) / 5 }",
                "cost(q: int) = (q + 4) / 5",
            ),
            (
                "rs",
                "pub fn delta(n: i32) -> i32 { 12 - fee(n) }",
                "delta(n: i32) = 12 - fee(n)",
            ),
            (
                "ts",
                "export function price(v: number) { return v / (v + 3); }",
                "price(v: number) = v / (v + 3)",
            ),
        ] {
            let f = super::helper(lang, src).unwrap();
            assert_eq!(f.excerpt(lang), expected);
            assert!(expected.len() < src.len());
        }
    }

    #[test]
    fn helper_must_close_over_one_parameter() {
        for (lang, line) in [
            ("go", "func scale(v int) int {\n\treturn (v + 4) / 3\n}"),
            ("rs", "pub fn scale(v: i32) -> i32 {\n    v * 2\n}"),
            (
                "ts",
                "export function scale(v: number): number {\n  return v % 10;\n}",
            ),
        ] {
            assert_eq!(
                super::helper(lang, line).map(|f| (f.name, f.nested)),
                Some(("scale", None))
            );
        }
        for expr in [
            "0",
            "x+y",
            "x + MAX",
            "x * x()",
            "x + f(y)",
            "f(x)+g(x)",
            "rate(x)",
            "f(x+1)",
            "x + (2",
            "x // secret",
            "x; run()",
            "x + 03",
            "x.amt",
            "x + 1 /* note */",
        ] {
            assert!(
                super::helper("go", &format!("func rate(x int) int {{ return {expr} }}")).is_none(),
                "{expr}"
            );
        }
    }

    #[test]
    fn chains_require_a_unique_closed_leaf() {
        let outer = "pub fn scale(x: i32) -> i32 { leaf(x) + 1 }";
        let leaf = "pub fn leaf(y: i32) -> i32 { y * 3 }";
        let resolve =
            |src: &str| table("rs", src, &["scale"], Some("scale"), "").map(|v| v.join("\n"));
        assert_eq!(
            resolve(&format!("{leaf}\n{outer}")),
            Some("scale(x: i32) = leaf(x) + 1\nleaf(y: i32) = y * 3".to_owned())
        );
        for rest in [
            String::new(),
            format!("{leaf}\n{leaf}"),
            leaf.replace("y * 3", "scale(y)"),
            leaf.replace("y * 3", "end(y)"),
            "pub const leaf: i32 = 3;".into(),
        ] {
            assert!(resolve(&format!("{outer}\n{rest}")).is_none());
        }
    }

    #[test]
    fn call_and_value_bindings_cannot_substitute_for_each_other() {
        let method = "pub fn tax(x: i32) -> i32 {\n    x * 3\n}";
        let raw = format!("pub const RATE: i32 = 4;\n{method}\npub const EXTRA: i32 = 8;");
        assert_eq!(
            table("rs", &raw, &["tax", "RATE"], Some("tax"), ""),
            Some(vec![
                "pub const RATE: i32 = 4;".into(),
                "tax(x: i32) = x * 3".into()
            ])
        );
        assert!(table("rs", &raw, &["tax"], None, "").is_none());
        assert!(table("rs", &raw, &["RATE"], Some("RATE"), "").is_none());
        assert!(table("rs", &format!("{raw}\n{method}"), &["tax"], Some("tax"), "").is_none());
    }

    #[test]
    fn constants_are_unique_literal_lines_in_source_order() {
        let src = "export const a = 1;\nexport const ignored = 8;\nexport const b = 22;";
        assert_eq!(
            table("ts", src, &["b", "a"], None, ""),
            Some(vec![
                "export const a = 1;".into(),
                "export const b = 22;".into()
            ])
        );
        for invalid in [
            "export const a = 0x10;",
            "export const a = 01;",
            "export const a = 2147483648;",
            "export const a = 3; // extra",
            "export const a = 2;\nexport const a = 3;",
            "export const a = 5;\nexport const b = a;",
            "export const a = 5;\n/* stale */",
            "export const a = 5;\nexport const b = 2;\nexport const b = 2;",
        ] {
            assert!(
                table("ts", invalid, &["a"], None, "").is_none(),
                "{invalid}"
            );
        }
        assert!(
            table(
                "go",
                "package other\nconst a = 5",
                &["a"],
                None,
                "package main"
            )
            .is_none()
        );
        assert!(table("rs", "pub const A: i32 = 5;", &["A", "B"], None, "").is_none());
    }
}
