//! Literal tool and project targets. No command execution or shell expansion.
use super::*;
pub(super) fn choice<'a>(args: &'a Value, keys: &[&str]) -> Option<Option<&'a str>> {
    let mut found = None;
    for k in keys {
        if let Some(v) = args.get(k) {
            let s = v.as_str().filter(|s| !s.is_empty())?;
            if found.is_some_and(|prev| prev != s) {
                return None;
            }
            found = Some(s)
        }
    }
    Some(found)
}
pub(super) fn absolute(base: Option<&Path>, p: &str) -> Option<PathBuf> {
    if Path::new(p).is_absolute() {
        Some(PathBuf::from(p))
    } else {
        Some(base?.join(p))
    }
}
// Parse only a complete literal single-file read. Never run or expand shell text.
fn literal_read(line: &str, base: &Path) -> Option<(&'static str, PathBuf)> {
    use std::sync::LazyLock;
    static READ: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r#"^(?:cat(?: -n)?|less|(?:head|tail)(?: -(?:n *[+]?)?[0-9]+)?"#,
            r#"|sed -n (?:'[0-9]+(?:,[0-9$]+)?p'|"[0-9]+(?:,[0-9$]+)?p"|[0-9]+(?:,[0-9]+)?p)"#,
            r#"|(?:rg|grep)(?: -[inFw]+)* +(?:'[a-zA-Z0-9_. |:-]+'|"[a-zA-Z0-9_. |:-]+"|[a-zA-Z0-9_.]+))"#,
            r#" +(?:-- +)?(?:'([a-zA-Z0-9_./ -]+)'|"([a-zA-Z0-9_./ -]+)"|([a-zA-Z0-9_./-]+))$"#,
        )).expect("literal read")
    });
    let m = READ.captures(line)?;
    let path = (1..=3).find_map(|i| m.get(i))?.as_str();
    if path.starts_with('-') || path.split('/').any(|part| part == "..") {
        return None;
    }
    let file = base.join(path);
    let kind = if line.starts_with("rg ") || line.starts_with("grep ") {
        "search"
    } else {
        "inspect"
    };
    (file.canonicalize().ok()? == file && file.is_file()).then_some((kind, file))
}
// A successful list need not have read every operand. Keep at most one
// literal leading request, separately from a confirmed observation.
pub(super) struct Leading {
    pub file: PathBuf,
    pub confirmed_on_success: Option<PathBuf>,
}

// Every path in a compound read must stay in the same checkout. Bound
// filesystem probes even for deep, agent-supplied relative paths.
pub(super) fn local_operand(file: &Path, base: &Path) -> bool {
    let Some(parent) = file.parent().filter(|p| p.starts_with(base)) else {
        return false;
    };
    parent
        .ancestors()
        .take_while(|p| *p != base)
        .enumerate()
        .all(|(i, p)| i < 16 && matches!(p.join(".git").try_exists(), Ok(false)))
}

fn leading(line: &str, base: &Path, guarded_cd: bool) -> Option<Leading> {
    let end = line.find([';', '|', '&', '\n'])?;
    let first = line[..end].trim_end();
    let rest = &line[end..];
    let ("inspect", file) = literal_read(first, base)? else {
        return None;
    };
    if !file.starts_with(base) || (rest.starts_with('&') && !rest.starts_with("&&")) {
        return None;
    }
    // With one separator throughout, success proves the first read of an
    // AND-list or the final read of a plain sequence. Do not mix operators.
    let confirmed_on_success = guarded_cd
        .then(|| {
            let and = rest.starts_with("&&");
            let delimiter = if and { "&&" } else { ";" };
            let mut last = None;
            for (i, part) in rest.strip_prefix(delimiter)?.split(delimiter).enumerate() {
                if i >= 7 {
                    return None;
                }
                let ("inspect", path) = literal_read(part.trim(), base)? else {
                    return None;
                };
                if !local_operand(&path, base) {
                    return None;
                }
                last = Some(path);
            }
            if and { Some(file.clone()) } else { last }
        })
        .flatten();
    Some(Leading {
        file,
        confirmed_on_success,
    })
}

type ShellTarget = (&'static str, PathBuf, Option<PathBuf>, Option<Leading>);
pub(super) fn shell(line: &str, mut base: Option<PathBuf>) -> Option<ShellTarget> {
    if line.len() > 4096 {
        return None;
    }
    let mut command = Regex::new(r"^set -e\s*;\s*")
        .ok()?
        .replace(line.trim_start(), "")
        .into_owned();
    let prefix=Regex::new(r#"^(cd|git -C)\s+(?:'([^']+)'|"([^"$\x60\\]+)"|([^\s;&|<>"'$\\\x60*?()]+))\s*(?:(&&|;)\s*|\s+)"#).ok()?;
    let mut guarded_cd = true;
    if let Some(m) = prefix.captures(&command) {
        let cd = &m[1] == "cd";
        if cd != m.get(5).is_some() {
            return None;
        }
        guarded_cd = !cd || m.get(5)?.as_str() == "&&";
        let arg = (2..=4).find_map(|i| m.get(i))?.as_str();
        base = if m.get(4).is_some() && arg.starts_with("~/") {
            Some(PathBuf::from(std::env::var_os("HOME")?).join(&arg[2..]))
        } else {
            absolute(base.as_deref(), arg)
        };
        command = format!(
            "{}{}",
            if cd { "" } else { "git " },
            &command[m.get(0)?.end()..]
        );
    }
    let mut base = base?;
    let line = command.trim();
    if Regex::new(r"(?:^|\s|[;&|])(?:cd|pushd|popd|git\s+-C)\s|\$\(|\x60")
        .ok()?
        .is_match(line)
    {
        return None;
    }
    // fd discovers names, never file contents. Only accept simple local
    // searches, excluding command execution and alternate working directories.
    let mut words = line.split_whitespace();
    if matches!(
        words.next()?,
        "fd" | "fdfind"
            | "/opt/homebrew/bin/fd"
            | "/usr/bin/fdfind"
            | "/usr/bin/fd"
            | "/usr/local/bin/fd"
    ) {
        if !guarded_cd || line.contains([';', '|', '&', '>', '<', '\n', '\r', '$', '`', '~']) {
            return None;
        }
        for arg in words {
            let arg = arg.trim_matches(['\'', '"']);
            if matches!(arg, "--help" | "--version" | "-h" | "-V")
                || arg.contains('=')
                || arg.starts_with('/')
                || arg.split('/').any(|v| v == "..")
                || arg.contains(['\'', '"'])
                || (arg.contains('\\')
                    && (arg.contains('/') || arg.replace(r"\.", "").contains('\\')))
                || arg.starts_with("--exec")
                || arg.starts_with("--base-directory")
                || arg.starts_with("--search-path")
                || (arg.starts_with('-') && !arg.starts_with("--") && arg.contains(['x', 'X']))
            {
                return None;
            }
        }
        return Some(("search", base, None, None));
    }
    if let Some((kind, file)) = literal_read(line, &base) {
        // An unguarded cd can fail while the read still succeeds elsewhere.
        if !guarded_cd {
            let request = (kind == "inspect" && file.starts_with(&base)).then_some(Leading {
                file,
                confirmed_on_success: None,
            });
            return Some((kind, base, None, request));
        }
        return Some((kind, file.parent()?.to_owned(), Some(file), None));
    }
    let mut inspected = None;
    if Regex::new(r#"(?:^|\s)["']?(?:/|~/|\.\./)"#)
        .ok()?
        .is_match(line)
    {
        // A single literal path can identify the checkout even when a host
        // launches the tool outside Git. Never parse combined commands here.
        let m=Regex::new(r#"^(?:cat|head|tail|less|ls(?: -[alh]+)?|rg --files|rg [a-zA-Z0-9_]+|grep [a-zA-Z0-9_]+)\s+(?:'(/[^']+)'|"(/[^"$\x60\\]+)"|(/[^\s;&|<>"'$\\\x60*?()]+))$"#).ok()?.captures(line)?;
        let file = Path::new((1..=3).find_map(|i| m.get(i))?.as_str())
            .canonicalize()
            .ok()?;
        if file.is_dir() && (line.starts_with("ls ") || line.starts_with("rg ")) {
            return Some((
                if line.starts_with("ls ") {
                    "inspect"
                } else {
                    "search"
                },
                file,
                None,
                None,
            ));
        }
        if !file.is_file() {
            return None;
        }
        base = file.parent()?.to_owned();
        if matches!(
            line.split_whitespace().next(),
            Some("cat" | "less" | "head" | "tail")
        ) {
            return None;
        }
        inspected = Some(file);
    }
    for (pattern, signal) in [
        (
            r"^(rg|grep|git grep|find|umbra (search|symbol|map))\s",
            "search",
        ),
        (
            r"^(ls|cat|sed|head|tail|less|git (show|diff|status))(\s|$)",
            "inspect",
        ),
        (
            r"^(cargo (test|nextest run)|npm (run )?test|go test|node --test|pytest|python3? -m (pytest|unittest))(\s|$)",
            "attempt",
        ),
    ] {
        if Regex::new(pattern).ok()?.is_match(line) {
            let request = if signal == "inspect" && inspected.is_none() {
                leading(line, &base, guarded_cd)
            } else {
                None
            };
            return Some((signal, base, inspected, request));
        }
    }
    None
}
// Permit one explicit project header followed by one unmodified request.
// The ordinary target grammar still validates the entire normalized text.
pub(super) fn intact_request(raw: &str, clean: &str) -> bool {
    if !raw.contains(['\r', '\n']) {
        return raw == clean;
    }
    if raw.len() > 240 {
        return false;
    }
    let Some((title, task)) = raw.split_once('\n') else {
        return false;
    };
    let title = title.strip_suffix('\r').unwrap_or(title);
    let Some((kind, name)) = title.split_once(": ") else {
        return false;
    };
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "repo" | "repository" | "project"
    ) && !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
        && !task.contains(['\r', '\n'])
        && !task.is_empty()
        && format!("{title} {task}") == clean
}

// Outside Git, only an explicit single project is knowable before an operation.
// A trailing action restriction does not negate the preceding project choice.
// Strip it only for target detection. Learning still receives the original constraints.
pub(super) fn named_project(text: &str, detached: bool) -> Option<&str> {
    if text.len() > 240 || text.contains(['\n', '\r', '`', '"', '<', '>', '\\']) {
        return None;
    }
    // Permit a single conversational lead-in only before an explicit target.
    let lead = Regex::new(
        r"(?i)^(?:(?:sweet|nice|okay|ok|great)[,!]?[ ]+)?(?:let['’]s |can we |could you |can you )",
    )
    .ok()?;
    let text = lead.find(text).map_or(text, |m| &text[m.end()..]);
    // Strip only complete, target-free follow-up clauses. Never scan an
    // arbitrary sentence for a repository substring or ignore a second name.
    let follow = Regex::new(r"(?i)^(?:then )?(?:(?:review|update|run|check|verify|add|fix|write) (?:the )?(?:tests|regression tests|checks|readme|docs|documentation|changelog|homebrew formula|formula|release notes|build)|(?:commit|push|install|test|validate|verify)(?: it| locally| thoroughly)?)[.!?]?$").ok()?;
    let mut text = text;
    while let Some((head, tail)) = text.rsplit_once(", ") {
        let mut parts = tail.split(" and ");
        if parts.next().is_some_and(|first| follow.is_match(first))
            && parts.all(|part| {
                follow.is_match(part)
                    || matches!(
                        part.trim_end_matches(['.', '!', '?'])
                            .to_ascii_lowercase()
                            .as_str(),
                        "readme"
                            | "the readme"
                            | "changelog"
                            | "the changelog"
                            | "release notes"
                            | "the release notes"
                    )
            })
        {
            text = head;
        } else {
            break;
        }
    }
    let restriction = Regex::new(r"(?i)[.!?;,]\s+no (?:other )?(?:reads?|edits?|writes?|changes?|operations?|tests?|web)(?:(?:, | or | and )(?:reads?|edits?|writes?|changes?|operations?|tests?|web))*[.!]?$").ok()?;
    let text = restriction.find(text).map_or(text, |m| &text[..m.start()]);
    let blocked = Regex::new(r"(?i)\b(no|not|never|avoid|ignore|except|unless|without|don't|leave|instead|quoted?|example|assistant|system|agent|if|or)\b").ok()?;
    if blocked.is_match(text) || text.contains(", ") {
        return None;
    }
    let target=Regex::new(r"(?i)(?:^|\s)(?:in (?:the )?|inside (?:the )?|repo: |project: |repository: )(?:~/Repos/)?([a-z0-9_][a-z0-9_-]{0,63})(?:[.,:!?]|\s|$)").ok()?;
    // A direct object must explicitly name a repository. Bare nouns are ambiguous.
    let object=Regex::new(r"(?i)^(?:please )?(?:review|audit|inspect|check|search|debug|fix|test|push|commit|build|update) (?:(?:all|the|these|those|last|latest|recent|one|two|three|[0-9]{1,3}) )*([a-z0-9_][a-z0-9_-]{0,63}) (?:repository|repo|project|commits?|changes|tests?|docs|branch|build)(?:[.!?]|$)").ok()?;
    // A literal checkout operand is stronger than a bare noun. Anchor
    // both ends to exclude extra paths, negation and compound requests.
    if text.contains("~/Repos/")
        && let Some(m) = Regex::new(
            r"(?i)^(?:please )?(?:inspect|review|test|check|audit|build|update|sync) ~/Repos/([a-z0-9_][a-z0-9_-]{0,63})/?[.!?]?$",
        ).ok()?.captures(text)
    {
        return Some(m.get(1)?.as_str());
    }
    let explicit_object = |text: &str| {
        object.captures(text).is_some_and(|m| {
            !matches!(
                m[1].to_ascii_lowercase().as_str(),
                "the"
                    | "all"
                    | "these"
                    | "those"
                    | "my"
                    | "our"
                    | "your"
                    | "this"
                    | "that"
                    | "last"
                    | "latest"
                    | "recent"
            )
        })
    };
    if object.find(text).is_some_and(|m| m.end() != text.len()) {
        return None;
    }
    let prefix = Regex::new(
        r"^(?:~/Repos/)?([a-zA-Z0-9_][a-zA-Z0-9_-]{0,63})(?: repo| repository| project)?:\s",
    )
    .ok()?;
    // A release number disambiguates the project from a bare noun. Require
    // one target and a complete request rather than scanning arbitrary prose.
    let release = Regex::new(r"(?i)^(?:please )?(?:(?:(?:commit|push|review|build|test) and )?(?:release|ship|test|review|prepare|build|publish|install|upgrade|implement|verify|validate)|(?:implement|test|review) (?:all|these|those)(?: [0-9]+)? for) (?:the )?([a-z0-9_][a-z0-9_-]{0,63}) v[0-9]+[.][0-9]+(?:[.][0-9]+)?(?: (?:release|upgrade|changes|release notes))?[.!?]?$").ok()?;
    let label = prefix
        .captures(text)
        .or_else(|| release.captures(text))
        .or_else(|| object.captures(text).filter(|_| explicit_object(text)))
        .filter(|m| {
            !matches!(
                m[1].to_ascii_lowercase().as_str(),
                "repo" | "project" | "repository"
            )
        });
    // Search again after the label so a second project cannot be
    // hidden by overlapping matches such as "Sample repo: review in Other".
    let (hit, rest) = if let Some(label) = label {
        (label.get(1)?, &text[label.get(0)?.end()..])
    } else {
        let hit = target.captures(text)?.get(1)?;
        (hit, &text[hit.end()..])
    };
    let name = hit.as_str();
    // Empty workspace windows have no relative base. Accept an explicit
    // home checkout or repository label, never an incidental "in X".
    if detached && !text.contains("~/Repos/") {
        let before = text[..hit.start()].to_ascii_lowercase();
        let after = text[hit.end()..].to_ascii_lowercase();
        let label = ["repo", "repository", "project"].iter().any(|noun| {
            before == format!("{noun}: ")
                || after
                    .strip_prefix(' ')
                    .and_then(|s| s.strip_prefix(noun))
                    .is_some_and(|end| end.starts_with(": ") || matches!(end, "" | "." | "!" | "?"))
        });
        if !label || text.contains('/') {
            return None;
        }
    }
    let tail = &text[hit.end()..];
    if tail.starts_with('.')
        && tail
            .as_bytes()
            .get(1)
            .is_some_and(|b| !b.is_ascii_whitespace())
        || tail
            .trim_start_matches([',', ' '])
            .to_ascii_lowercase()
            .split_whitespace()
            .find(|word| !matches!(*word, "repo" | "repository" | "project"))
            == Some("and")
    {
        return None;
    }
    if target.is_match(rest) || explicit_object(rest.trim()) {
        return None;
    }
    // Never resolve a path supplied in prose. Accept only simple relative paths
    // rooted at the same named project, or its explicit ~/Repos spelling.
    for word in text.split_whitespace().filter(|w| w.contains('/')) {
        let path = word.trim_end_matches([',', ':', '!', '?', ';']);
        let path = path.strip_suffix('.').unwrap_or(path);
        if path.strip_prefix("~/Repos/") == Some(name) && text[..hit.start()].ends_with("~/Repos/")
        {
            continue;
        }
        let (root, rest) = path.split_once('/')?;
        if root != name
            || rest.split('/').any(|part| {
                matches!(part, "" | "." | "..")
                    || !part
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            })
        {
            return None;
        }
    }
    Some(name)
}
