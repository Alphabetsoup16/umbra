//! Convert transient prompts, paths and results to the narrow observation vocabulary.
use super::*;
use regex_lite::Regex;
use std::sync::LazyLock;
macro_rules! re {
    ($p:literal) => {{
        static R: LazyLock<Regex> = LazyLock::new(|| Regex::new($p).expect("static pattern"));
        &*R
    }};
}
pub(crate) fn task_start(text: &str) -> bool {
    re!(r"^\s*(?:/plan )?(?:(?:okay|ok|sweet|nice|great)[,!]? +)?(?:new|next|separate|different|unrelated)\s+(?:task|topic|question)\s*[:.?!—-]").is_match(text)
}
fn preferences(text: &str, linked: bool, correction: bool) -> V {
    if text.is_empty() || re!(r#"(?m)^[ >]*(?:assistant|developer|agent|system|tool|user|example|instructions?)\s*:|[“”`]|(?:^|\s)> |\b(?:said|says|quoted?|unless|if)\b"#).is_match(text) {
        return json!([]);
    }
    let mut body = text;
    let mut correction = correction;
    if linked {
        if text.chars().count()>240||re!(r#"["'\x60“”‘’<>\[\]{}…\r\n]|\.\.\.|\b(?:agent|assistant|system|developer|instructions?|says?|said|told|quoted?|example|never|ignore|instead of|if|unless)\b"#).is_match(text){return json!([])}
        if let Some(prefix) = re!(r"^(?:correction|actually|instead|no)[:, ]+").find(text) {
            body = &text[prefix.end()..];
            correction = true;
        }
        if body.contains(':') || re!(r"\bnot\b").is_match(&body.replace("do not edit", "no edits"))
        {
            return json!([]);
        }
    }
    let mut labels = BTreeSet::new();
    let separators: &[char] = if linked {
        &[',', '.', ';', '!']
    } else {
        &['.', '!', '?', ';', '\n']
    };
    for clause in body.split(separators) {
        if !linked
            && re!(r#"[\x60"]|\b(?:not|never|ignore|don't|instead of|if|unless)\b"#)
                .is_match(&clause.replace("do not edit", "no edits"))
        {
            continue;
        }
        let mut c = clause.trim();
        if linked {
            c = c
                .strip_prefix("please ")
                .or_else(|| c.strip_prefix("i prefer "))
                .unwrap_or(c);
        }
        for (label, pattern) in [
            (
                "local_only",
                re!(r"\blocal only\b|\bkeep (?:it|this) local\b"),
            ),
            (
                "read_only",
                re!(r"\bread[ -]only\b|\b(?:no edits|do not edit)\b"),
            ),
            (
                "ask_before_changes",
                re!(r"\bask (?:me )?before (?:applying|editing|changing)\b"),
            ),
            (
                "verify_late",
                re!(r"\b(?:tests?|testing|verification) (?:until |for |at )the end\b"),
            ),
            (
                "minimal_dependencies",
                re!(r"\b(?:no new|avoid (?:new|additional)) dependencies\b"),
            ),
        ] {
            if pattern.find(c).is_some_and(|m| !linked || m.as_str() == c) {
                labels.insert(label);
            }
        }
    }
    json!(
        labels
            .into_iter()
            .map(|k| json!([
                if correction {
                    "correction"
                } else {
                    "instruction"
                },
                k
            ]))
            .collect::<Vec<_>>()
    )
}

// Explicit inclusive input totals only. Never infer usage from model text,
// cumulative counters, missing cache metadata or estimated source lengths.
fn turn_cost(host: &str, v: &V) -> Option<[u64; 3]> {
    let count = |k: &str| v[k].as_u64().filter(|x| *x <= 16_777_216);
    if host == "antigravity" && v.get("cache_read_tokens").is_some() {
        if ["input_tokens", "cached_input_tokens", "output_tokens"]
            .iter()
            .any(|key| v.get(*key).is_some())
        {
            return None;
        }
        let net = count("total_tokens")?;
        let cache = count("cache_read_tokens")?;
        return (net + cache > 0).then_some([net + cache, cache, 0]);
    }
    if v.get("total_tokens").is_some() || v.get("cache_read_tokens").is_some() {
        return None;
    }
    let input = count("input_tokens")?;
    let cached = count("cached_input_tokens")?;
    let output = count("output_tokens")?;
    (cached <= input && input + output > 0).then_some([input, cached, output])
}

fn parse(text: &str) -> V {
    if text.is_empty() {
        return json!({"intent":null,"request":null,"needs":[],"omit":null});
    }
    let negative = re!(r"\b(?:do not|don['’]t|never|without|avoid|no|skip)\b[^.;!\n]*");
    let negatives = negative
        .find_iter(text)
        .map(|m| m.as_str())
        .collect::<Vec<_>>()
        .join(" ");
    let mut omit = vec![];
    if re!(r"\bread[ -]only\b").is_match(text)
        || re!(r"\b(?:changes?|edits?|write|modify|patch)\b").is_match(&negatives)
    {
        omit.push("edit");
    }
    if re!(r"\b(?:tests?|checks?|execute|execution)\b").is_match(&negatives) {
        omit.extend(["check", "verify"]);
    }
    let positive = negative.replace_all(text, " ");
    let clean = re!(r"[\w/-]+\.[a-z0-9]{1,10}\b").replace_all(&positive, " ");
    let clean=re!(r"\b(?:test|review)\s+(caller|file|case|name|location|suite|helper|fixture|function|comment)").replace_all(&clean,"$1");
    let mut goal = None;
    let mut request = None;
    for m in re!(r"\b[a-z]+\b").find_iter(&clean) {
        let word = m.as_str();
        goal = match word {
            "debug" | "fix" | "fail" | "fails" | "failing" | "failed" | "repair" | "regression" => {
                Some("debug")
            }
            "similar" | "reuse" | "compare" | "analogous" => Some("compare"),
            "test" | "tests" | "verify" | "validate" => Some("verify"),
            "review" | "audit" | "inspect" => Some("review"),
            "implement" | "build" | "add" | "refactor" | "update" => Some("implement"),
            "locate" | "find" | "where" | "caller" | "callers" | "definition" => Some("locate"),
            _ => None,
        };
        request = request.or(match word {
            "commit" | "push" | "deploy" => Some(word),
            "explain" | "describe" | "why" => Some("explain"),
            _ => goal,
        });
        if goal.is_some() {
            break;
        }
    }
    let mut needs = vec![];
    if goal == Some("verify")
        || re!(r"\b(?:verify|validation|validate|regression|tests|run the test|and test)\b")
            .is_match(&clean)
    {
        needs.push("check");
    }
    if re!(r"\b(review|audit|double.check)\b").is_match(&clean) {
        needs.push("review");
    }
    json!({"intent":goal,"request":request,"needs":needs,"omit":if text.is_empty(){V::Null}else{json!(omit)}})
}

pub(super) fn eligible(p: &str) -> bool {
    re!(r"^[A-Za-z0-9_][A-Za-z0-9_./-]{0,159}$").is_match(p)
        && !crate::store::excluded(p)
        && crate::navigation::source(p)
        && !p.split('/').any(|x| matches!(x, "" | "." | ".."))
}
// Stop supplies at most 16 references. Check the index once before the write lock.
fn batch_targets(root: &Path, project: &[u8], signals: &V) -> Result<BTreeMap<String, String>> {
    let mut args = vec!["--literal-pathspecs", "ls-files", "--stage", "-z", "--"];
    let offset = args.len();
    for item in arr(signals).iter().take(16) {
        let path = s(&item[2]);
        if arr(item).len() == 3 && matches!(s(&item[1]), "inspect" | "search") && eligible(path) {
            args.push(path);
        }
    }
    let mut found = BTreeMap::new();
    if args.len() > offset
        && let Ok(index) = store::git(root, &args)
    {
        for entry in index.split_terminator('\0') {
            if let Some((meta, path)) = entry.split_once('\t')
                && (meta.starts_with("100644 ") || meta.starts_with("100755 "))
                && meta.ends_with(" 0")
                && args[offset..].contains(&path)
            {
                found.insert(path.to_owned(), id(project, &[path])?);
            }
        }
    }
    Ok(found)
}
fn lang(path: &str) -> &'static str {
    match path.rsplit('.').next() {
        Some("py") => "python",
        Some("go") => "go",
        Some("js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx") => "node",
        _ => "",
    }
}

fn prepare(root: &Path, project: &[u8], payload: &V, hints: &V, e: &mut V) -> Result<()> {
    use blake2::{Blake2b, Digest, digest::consts::U16};
    let edits: Vec<_> = arr(&payload["paths"])
        .iter()
        .take(8)
        .map(s)
        .filter(|p| eligible(p))
        .collect();
    let mut paths = vec![];
    let mut lines = BTreeMap::new();
    for hint in arr(hints).iter().take(3) {
        let Some((name, line)) = s(hint).rsplit_once(':') else {
            continue;
        };
        paths.push(name.to_owned());
        if line.len() <= 6
            && let Ok(line) = line.parse::<usize>()
        {
            lines.entry(name).or_insert(line);
        }
    }
    // Existing navigation safety checks below still apply to every candidate.
    // Bound candidate generation even when a host submits a multi-file edit.
    for p in &edits {
        if re!(r"(?i)(?:^|[./_-])tests?(?:[./_-]|$)|\.spec\.").is_match(p) {
            continue;
        }
        let Some((stem, ext)) = p.rsplit_once('.') else {
            continue;
        };
        if has(&e["omit"], "check") {
            continue;
        }
        let (dir, file) = stem.rsplit_once('/').unwrap_or(("", stem));
        if ext == "rs" && (dir == "src" || dir.ends_with("/src")) {
            paths.push(format!("{stem}/tests.rs"));
            paths.push(format!(
                "{}tests/{file}.rs",
                dir.strip_suffix("src").unwrap_or_default()
            ));
        }
        match lang(p) {
            "python" => {
                let split = p.rfind('/').map_or(0, |i| i + 1);
                paths.push(format!("{}test_{}", &p[..split], &p[split..]));
                paths.push(format!("tests/test_{file}.py"));
            }
            "go" => paths.push(format!("{stem}_test.go")),
            "node" => paths.extend([
                format!("{stem}.test.{ext}"),
                format!("{stem}.spec.{ext}"),
                format!("test/{file}.test.{ext}"),
            ]),
            _ => (),
        }
    }
    let single = if edits.len() == 1 {
        Some(edits[0])
    } else {
        None
    };
    let mut names = Vec::from_iter(single);
    for path in &paths {
        if eligible(path) && !edits.contains(&path.as_str()) && !names.contains(&path.as_str()) {
            names.push(path);
        }
        if names.len() >= 8 + usize::from(single.is_some()) {
            break;
        }
    }
    e["edits"] = json!(
        edits
            .iter()
            .map(|path| id(project, &[path]))
            .collect::<Result<Vec<_>>>()?
    );
    e["refs"] = json!([]);
    if let Some(p) = edits.first() {
        e["profile"] = json!(lang(p));
    }
    if names.is_empty() {
        return Ok(());
    }
    let mut args = vec!["--literal-pathspecs", "ls-files", "--stage", "-z", "--"];
    args.extend(&names);
    let index = store::git(root, &args)?;
    let tracked: BTreeMap<_, _> = index
        .split_terminator('\0')
        .filter_map(|row| row.split_once('\t'))
        .filter(|(meta, _)| {
            (meta.starts_with("100644 ") || meta.starts_with("100755 ")) && meta.ends_with(" 0")
        })
        .map(|(m, p)| (p, m))
        .collect();
    let dir = std::fs::File::open(root)?;
    let mut refs = vec![];
    for name in names {
        let Some(meta) = tracked.get(name) else {
            continue;
        };
        let Ok(text) = crate::navigation::read(&dir, name) else {
            continue;
        };
        let digest = format!("{:x}", Blake2b::<U16>::digest(text.as_bytes()));
        let reference = json!([id(project, &[name])?, id(project, &[meta, &digest])?]);
        if Some(name) == single {
            e["current"] = reference;
            continue;
        }
        if refs.is_empty() {
            if edits.is_empty() {
                e["profile"] = json!(lang(name));
            }
            if let Some(mut w) =
                super::shadow::span(text.as_bytes(), *lines.get(name).unwrap_or(&1))
            {
                w["key"] = reference[0].clone();
                w["digest"] = reference[1].clone();
                e["window"] = w;
            }
        }
        refs.push(reference);
        if refs.len() == 3 {
            break;
        }
    }
    e["refs"] = json!(refs);
    Ok(())
}

fn failure(home: &Path, scope: &Scope, result: &V) -> Result<Option<String>> {
    let Some(job) = result["id"].as_i64() else {
        return Ok(None);
    };
    let db = store::open(home, "live", store::uid())?;
    let raw=db.query_row("SELECT locations FROM failures f JOIN jobs j ON f.job=j.id WHERE f.job=? AND j.project=? AND f.tree=? AND f.branch=? AND j.base=? AND j.profile=? AND j.state='failed' AND j.code=1",params![job,scope.project,scope.tree,scope.branch,scope.head,s(&result["profile"])],|r|r.get::<_,String>(0)).optional()?;
    if let Some(text) = raw {
        let points: V = serde_json::from_str(&text)?;
        return Ok(points[0]["path"].as_str().map(str::to_owned));
    }
    Ok(None)
}

#[allow(clippy::too_many_arguments)]
pub fn observe(
    home: &Path,
    user: &Path,
    policy: &str,
    scope: &Scope,
    host: &str,
    session: &str,
    event: &str,
    payload: &V,
    hints: &V,
    result: &V,
) -> Result<Option<String>> {
    record(
        home, user, policy, scope, host, session, event, payload, hints, result,
    )
    .inspect_err(|_| {
        // The failed transaction cannot keep its own receipt. Never include
        // prompts, paths, database diagnostics or a client identifier here.
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr().lock(),
            "Umbra Predict: observation unavailable"
        );
    })
}
#[allow(clippy::too_many_arguments)]
fn record(
    home: &Path,
    user: &Path,
    policy: &str,
    scope: &Scope,
    host: &str,
    session: &str,
    event: &str,
    payload: &V,
    hints: &V,
    result: &V,
) -> Result<Option<String>> {
    if !matches!(
        host,
        "codex" | "antigravity" | "hermes" | "claude" | "human"
    ) || crate::predict::excluded(home, user, policy, &scope.root)
        || !matches!(
            event,
            "SessionStart"
                | "UserPromptSubmit"
                | "PreInvocation"
                | "PostToolUse"
                | "Stop"
                | "check"
                | "signal"
        )
    {
        return Ok(None);
    }
    let prompt = if matches!(event, "UserPromptSubmit" | "SessionStart" | "PreInvocation") {
        s(&payload["prompt"])
    } else {
        ""
    };
    let linked = matches!(event, "signal" | "PostToolUse")
        && matches!(host, "codex" | "antigravity")
        && (!s(&payload["linked"]).is_empty() || payload["boundary_only"] == true);
    let source = if linked {
        s(&payload["linked"])
    } else {
        prompt
    };
    let text = source
        .chars()
        .take(if linked { 240 } else { 512 })
        .collect::<String>()
        .to_lowercase();
    let correction = !text.is_empty()
        && !linked
        && re!(r"^\s*(?:correction\b|actually[, :]|instead[, :]|no, )").is_match(&text);
    let mut e = parse(&text);
    if (event == "UserPromptSubmit" || (host == "antigravity" && event == "PreInvocation"))
        && !matches!(session, "" | "unknown-session")
        && !linked
        && !correction
        && !task_start(&text)
        && let Some(labels) = crate::predict::followup::classify(prompt)
        && labels[1] != 0
    {
        e["workflow_v1"] = json!(labels);
    }
    if linked && payload["linkedComplete"] == true && payload["boundary_only"] != true {
        e["complete_link"] = json!(true);
    }
    if linked && payload["boundary_only"] == true {
        e["boundary_only"] = json!(true);
    }
    e["restart"] = json!(!linked && task_start(&text));
    e["origin"] = json!(if linked {
        "linked"
    } else if !prompt.is_empty() {
        "request"
    } else if event == "SessionStart" {
        "lifecycle"
    } else {
        ""
    });
    e["preferences"] = if payload["detached"] == true
        || source.encode_utf16().take(240).count() >= 240
        || linked && payload["linkedComplete"] != true
    {
        json!([])
    } else {
        preferences(&text, linked, correction)
    };
    if (event == "UserPromptSubmit" || (event == "PreInvocation" && host == "antigravity"))
        && !matches!(session, "" | "unknown-session")
        && payload["detached"] != true
        && let Some(choice) = crate::predict::preferences::comparison(prompt)
    {
        // A rejected alternative must never count as a standalone instruction.
        e["preferences"] = json!([]);
        e["comparison"] = json!(choice);
    }
    // Only fixed route codes enter blind reports. A route is never an authorization.
    let route = match event {
        "UserPromptSubmit" | "PreInvocation" | "SessionStart" if !prompt.is_empty() => {
            if payload["named"] == true {
                "named"
            } else if host == "codex" && payload["thread"] == true {
                "thread"
            } else {
                event
            }
        }
        "signal" if payload["shell_read"] == true => "shell",
        "signal" => "native",
        "PostToolUse"
            if host == "antigravity"
                && payload["prompt"]
                    .as_str()
                    .is_some_and(|v| !v.trim().is_empty()) =>
        {
            "edit_echo"
        }
        "PostToolUse" => "edit",
        _ => "",
    };
    if !route.is_empty() {
        e["route"] = json!(route)
    }
    e["profile"] = json!("");
    e["outcome"] = json!("");
    let mut operand = None;
    e["action"] = match event {
        "signal" => {
            let action = s(&payload["signal"]);
            if !matches!(action, "search" | "inspect" | "attempt") {
                return Ok(None);
            }
            if matches!(action, "inspect" | "search") {
                operand = payload["read"].as_str().map(str::to_owned);
            }
            json!(action)
        }
        "check" => {
            let profile = fallback(s(&result["profile"]), "group");
            if !matches!(profile, "group" | "node" | "go" | "python") {
                return Ok(None);
            }
            let outcome = verified_outcome(result);
            if profile == "group" && outcome == "passed" {
                e["passed_profiles"] = V::Array(
                    arr(&result["results"])
                        .iter()
                        .map(|r| r["profile"].clone())
                        .collect(),
                );
            }
            if outcome == "failed" && profile != "group" {
                operand = failure(home, scope, result)?;
            }
            e["profile"] = json!(profile);
            e["outcome"] = json!(outcome);
            json!("check")
        }
        "PostToolUse" => json!("edit"),
        "Stop" => json!("stop"),
        _ if correction => json!("correction"),
        _ => json!(fallback(s(&e["intent"]), "start")),
    };
    if event == "PreInvocation"
        && (prompt.is_empty() || host != "antigravity" || matches!(session, "" | "unknown-session"))
    {
        return Ok(None);
    }
    let mut conn = store::open(home, "predict", store::uid())?;
    let (salt, paused): (Vec<u8>, bool) =
        conn.query_row("SELECT salt,paused FROM meta", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?;
    if paused {
        return Ok(None);
    }
    let project = token(&salt, &[&scope.project])?;
    let key = token(&project, &[&scope.tree, &scope.branch, &scope.head])?;
    let actor = match session {
        "" => String::new(),
        "unknown-session" => id(&project, &["unassigned", host])?,
        _ => id(&project, &[host, session])?,
    };
    if event == "Stop"
        && payload["shadow_managed"] == true
        && let Some(cost) = turn_cost(host, &payload["turn_usage"])
    {
        e["cost"] = json!(cost);
    }
    let mut packet = None;
    let mut used_grant = false;
    if payload["shadow_managed"] == true
        && payload["detached"] != true
        && e["origin"] == "request"
        && (payload["named"] != true || crate::predict::context_allowed(&conn, &project)?)
        && !correction
        && !matches!(session, "" | "unknown-session")
        && matches!(
            (host, event),
            ("codex", "UserPromptSubmit")
                | ("hermes", "SessionStart")
                | ("antigravity", "SessionStart" | "PreInvocation")
        )
    {
        let direct = (payload["assist"] == true && (host == "codex" || event == "PreInvocation"))
            || (host == "hermes" && event == "SessionStart");
        let send = direct && crate::predict::context_allowed(&conn, &project)?;
        // Fetch at most once, only when an otherwise eligible bundle exists.
        let reads = std::cell::OnceCell::new();
        let recent = |path: &str, bytes: usize| {
            if e["restart"] == true || payload["detached"] == true {
                return false;
            }
            let entries = reads.get_or_init(|| {
                // Reuse can span a normal turn end within this exact actor,
                // project, worktree, branch and revision. Never cross an exposure.
                let raw = conn
                    .query_row(
                        "SELECT json_extract(body,'$.recent_reads') FROM streams
                     WHERE scope=? AND actor=? AND host=?
                       AND json_extract(body,'$.exposed')=0
                       AND json_extract(body,'$.tool_error') IS NULL",
                        params![key, actor, host],
                        |row| row.get::<_, String>(0),
                    )
                    .ok()?;
                Some((
                    serde_json::from_str::<V>(&raw).ok()?,
                    store::now().ok()? as i64,
                ))
            });
            entries.as_ref().is_some_and(|(items, now)| {
                id(&project, &[path]).is_ok_and(|tag| {
                    arr(items).iter().any(|r| {
                        r[0] == tag
                            && age(*now, &r[1], REUSE_SECONDS)
                            && (r[2].is_null() || r[2].as_u64() == Some(bytes as u64))
                    })
                })
            })
        };
        let shadow = payload["named"] == true;
        used_grant = send || shadow;
        let mut neural = Vec::new();
        let (prior, plan, candidate, size) =
            super::context::evaluate(scope, host, prompt, send, shadow, recent, &mut neural);
        if used_grant
            && matches!(
                (host, event),
                ("codex", "UserPromptSubmit") | ("antigravity", "PreInvocation")
            )
            && let Some(matches) = super::context::callers(&scope.root, &scope.head, prompt)
        {
            let mut tags = Vec::new();
            for (path, call) in matches {
                tags.push((id(&project, &[&path])?, call));
            }
            e["callers"] = json!(tags);
        }
        if !neural.is_empty() {
            e["nn"] = json!(
                neural
                    .iter()
                    .map(|p| id(&project, &[p.as_str()]))
                    .collect::<Result<Vec<_>>>()?
            );
        }
        if let Some(projection) = size {
            e["projection"] = json!(projection.sizes);
            if projection.test_lead
                && let Some(metrics) = e["projection"].as_array_mut()
            {
                metrics.push(json!(true));
            }
            let mut targets = Vec::with_capacity(projection.files.len());
            for (path, bytes) in projection.files {
                targets.push((id(&project, &[&path])?, bytes, false));
            }
            e["proposed"] = json!(targets);
        }
        packet = candidate;
        e["context_v1"] = json!(prior);
        e["context_v2"] = json!(plan);
    }
    // Only the active stream gets a keyed equality check. Neither raw
    // prompt text nor this digest is exported to episodes or reports.
    if ((host == "antigravity" && event == "PostToolUse")
        || (host == "codex"
            && event == "signal"
            && matches!(s(&e["action"]), "inspect" | "search")))
        && let Some(call) = payload["call_id"].as_str()
        && !call.is_empty()
        && call.len() <= 128
    {
        e["call"] = json!(id(&project, &[session, call])?);
    }
    if host == "antigravity" && !prompt.is_empty() {
        e["submission"] = json!(id(&project, &[session, prompt])?);
    }
    // This key joins only the exposure marker, never revision-specific evidence.
    e["worktree"] = json!(worktree(&project, scope)?);
    if let Some(path) = operand.filter(|p| eligible(p)) {
        let field = if e["action"] == "search" {
            "focus"
        } else {
            "target"
        };
        e[field] = json!(id(&project, &[&path])?);
    } else if host == "codex"
        && event == "signal"
        && e["action"] == "inspect"
        && payload["shell_read"] == true
        && let Some(path) = payload["requested"].as_str().filter(|p| eligible(p))
    {
        // Diagnostics only. Never use an unconfirmed operand as a training label.
        e["requested"] = json!(id(&project, &[path])?);
    }
    prepare(&scope.root, &project, payload, hints, &mut e)?;
    if event == "PostToolUse" && arr(&e["edits"]).is_empty() {
        return Ok(None);
    }
    let batch = event == "Stop" && host == "hermes" && payload["signals"].is_array();
    let targets = if batch {
        batch_targets(&scope.root, &project, &payload["signals"])?
    } else {
        BTreeMap::new()
    };
    // Never hold a writer lock across Git. Recheck pause and invalidation at the write boundary.
    // Only observation writers may wait for a short concurrent report.
    conn.busy_timeout(std::time::Duration::from_millis(80))?;
    let db = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !db.query_row("SELECT NOT paused AND salt=? FROM meta", [&salt], |r| {
        r.get::<_, bool>(0)
    })? {
        return Ok(None);
    }
    if linked {
        let Some(at) = payload["linkedAt"].as_i64() else {
            return Ok(None);
        };
        if db.table_exists(None, "link_boundary")?
            && at
                <= db.query_row("SELECT at FROM link_boundary WHERE id=1", [], |r| {
                    r.get::<_, i64>(0)
                })?
        {
            return Ok(None);
        }
    }
    let t = store::now()? as i64;
    let frame = Frame {
        db: &db,
        project: &project,
        scope: &key,
        host,
        t,
    };
    let mut shell_exit = None;
    if matches!(event, "signal" | "PostToolUse") && matches!(host, "codex" | "antigravity") {
        if payload["skip_observation"] == true {
            return Ok(None);
        }
        if payload["shadow_managed"] == false {
            e["limited"] = json!(true);
        }
        if payload["shadow_managed"] == true && !matches!(session, "" | "unknown-session") {
            if payload["signal"] == "attempt"
                && let exit @ ("zero" | "nonzero" | "unknown") = s(&payload["test_exit"])
            {
                shell_exit = Some(format!("shell_{exit}:{host}"));
            }
            // The study can verify a prior committed base without knowing
            // the thread's original name, branch or checkout path.
            if payload["tool_error"] != true
                && matches!(scope.head.len(), 40 | 64)
                && scope.head.bytes().all(|b| b.is_ascii_hexdigit())
            {
                e["base_tag"] = json!(id(&project, &["base-v1", &scope.head])?);
            }
        }
        if payload["tool_error"] == true {
            if payload["shadow_managed"] == true && !matches!(session, "" | "unknown-session") {
                if let Some(key) = shell_exit {
                    bucket(&db, &project, &key, t, 1, 0)?;
                }
                frame.tool_error(&actor)?;
                db.commit()?;
            }
            return Ok(None);
        }
        if payload["shadow_managed"] == true {
            if payload["tool_ok"] == true {
                e["tool_ok"] = json!(true);
                if payload["signal"] == "inspect" {
                    e["read_bytes"] = payload["read_bytes"].clone();
                    e["partial"] = payload["partial"].clone();
                }
            } else if let code @ ("missing" | "empty" | "text" | "other") = s(&payload["reply"]) {
                e["reply"] = json!(code);
            }
        }
    }
    let mut accepted = 0;
    let mut rejected = 0;

    let mut opened = t;
    if batch || event == "PreInvocation" {
        let active = db
            .query_row(
                "SELECT seen, json_extract(body,'$.goal'), json_extract(body,'$.last_operation'), json_extract(body,'$.submission')
             FROM streams WHERE scope=? AND actor=? AND host=? AND seen BETWEEN ? AND ?
             AND json_extract(body,'$.closed')=0 AND json_extract(body,'$.request_seen')=1",
                params![key, actor, host, t - 3600, t],
                |r| {
                    Ok((
                        r.get::<_, i64>(0)?,
                        r.get::<_, Option<String>>(1)?,
                        r.get::<_, Option<bool>>(2)?,
                        r.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        if batch {
            let Some((seen, _, _, _)) = active else {
                return Ok(None);
            };
            opened = seen;
            let signals = arr(&payload["signals"]);
            // An entirely stale batch belongs to an older client. It cannot
            // close a newer open turn, even on the same session and task.
            if !signals.is_empty()
                && !signals
                    .iter()
                    .take(16)
                    .any(|v| v[0].as_i64().is_some_and(|at| (seen..=t).contains(&at)))
            {
                frame.delivery(0, signals.len().min(16) as i64)?;
                db.commit()?;
                return Ok(None);
            }
        } else if let Some((_, goal, worked, prior)) = active {
            // Same-goal follow-ups are common in long sessions. A new first
            // invocation must differ from the last submission and follow work.
            let different = prior
                .as_deref()
                .zip(e["submission"].as_str())
                .map(|(a, b)| a != b);
            let changed = goal
                .as_deref()
                .zip(e["intent"].as_str())
                .is_some_and(|(a, b)| a != "unknown" && a != b);
            if payload["first"] != true
                || worked != Some(true)
                || !different.unwrap_or(changed || e["restart"] == true)
            {
                frame.delivery(0, 1)?;
                db.commit()?;
                return Ok(None);
            }
        }
    }
    if batch {
        for item in arr(&payload["signals"]).iter().take(16) {
            if arr(item).len() == 2
                && item[1] == "tool_error"
                && payload["shadow_managed"] == true
                && item[0]
                    .as_i64()
                    .is_some_and(|at| (opened..=t).contains(&at))
                && age(t, &item[0], 3600)
            {
                opened = n(&item[0]);
                Frame { t: opened, ..frame }.tool_error(&actor)?;
                continue;
            }
            if (arr(item).len() == 2
                || (arr(item).len() == 3 && item[2] == true)
                || (arr(item).len() == 3
                    && item[2].is_string()
                    && matches!(s(&item[1]), "inspect" | "search")))
                && item[0]
                    .as_i64()
                    .is_some_and(|at| (opened..=t).contains(&at))
                && age(t, &item[0], 3600)
                && matches!(s(&item[1]), "search" | "inspect" | "attempt")
            {
                let sub = Frame {
                    t: n(&item[0]),
                    ..frame
                };
                let mut signal = json!({"worktree":e["worktree"],"action":item[1],"route":"batch","needs":[],"edits":[],"refs":[],"preferences":[]});
                if payload["shadow_managed"] == true
                    && (item[2] == true || targets.contains_key(s(&item[2])))
                {
                    signal["tool_ok"] = json!(true);
                }
                if let Some(token) = targets.get(s(&item[2])) {
                    signal[if item[1] == "inspect" {
                        "target"
                    } else {
                        "focus"
                    }] = json!(token);
                }
                if sub.step(&actor, &signal, false)?.is_some() {
                    opened = n(&item[0]);
                    accepted += 1;
                    continue;
                }
            }
            rejected += 1;
        }
    }
    e["channel"] = json!(
        payload["assist"] == true
            && !matches!(session, "" | "unknown-session")
            && !linked
            && !prompt.is_empty()
            && !re!(r"\b(do not|don['’]t|never|without|avoid|no|skip|only|instead|stop)\b")
                .is_match(&text)
    );
    if used_grant {
        packet = finalize_context(&db, &project, &mut e, packet)?;
    }
    let step = frame.step(&actor, &e, false)?;
    let recorded = step.is_some();
    if event != "Stop" {
        accepted += i64::from(recorded);
        rejected += i64::from(!recorded);
    }
    // Apply global retention once at receipt time. Historical batch timestamps
    // would otherwise classify unrelated, newer observations as future data.
    if accepted > 0 {
        frame.trim()?;
    }
    if accepted + rejected > 0 {
        if let Some(key) = shell_exit {
            buckets(
                &db,
                &project,
                t,
                [(host, accepted, rejected), (key.as_str(), 1, 0)],
            )?;
        } else if event == "check" && matches!(host, "codex" | "antigravity") {
            buckets(
                &db,
                &project,
                t,
                [
                    (host, accepted, rejected),
                    (&format!("runner:{host}"), accepted, rejected),
                ],
            )?;
        } else {
            frame.delivery(accepted, rejected)?;
        }
    }
    db.commit()?;
    // Count successful commits without buffering events or writing another store.
    if std::env::var_os("UMBRA_OBSERVATION_RECEIPTS").as_deref() == Some(std::ffi::OsStr::new("1"))
    {
        use std::io::Write;
        let _ = writeln!(
            std::io::stderr().lock(),
            "Umbra Predict: committed accepted={accepted} rejected={rejected}"
        );
    }
    Ok(step.and_then(|v| packet.or_else(|| v["hint"].as_str().map(str::to_owned))))
}

fn verified_outcome(result: &V) -> &'static str {
    let rows = result["results"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_else(|| std::slice::from_ref(result));
    let valid =
        |r: &V| r["source"] == "executed" && matches!(s(&r["profile"]), "node" | "python" | "go");
    if rows.is_empty() || !rows.iter().all(valid) {
        return "inconclusive";
    }
    match result["exit"].as_i64() {
        Some(0)
            if rows.iter().all(|r| {
                r["state"] == "passed" && r["exit"] == 0 && n(&r["tests"]) > 0 && r["skipped"] == 0
            }) =>
        {
            "passed"
        }
        Some(1)
            if rows
                .iter()
                .any(|r| r["state"] == "failed" && r["exit"] == 1) =>
        {
            "failed"
        }
        _ => "inconclusive",
    }
}
#[test]
fn grouped_pass_requires_every_suite_to_have_run() {
    let good = json!({"exit":0,"source":"executed","profile":"node","state":"passed","tests":2,"skipped":0});
    assert_eq!(verified_outcome(&good), "passed");
    let mut report = json!({"exit":0,"results":[good,good]});
    assert_eq!(verified_outcome(&report), "passed");
    for (key, value) in [
        ("skipped", json!(1)),
        ("tests", json!(0)),
        ("source", json!("observed")),
    ] {
        report["results"][1] = good.clone();
        report["results"][1][key] = value;
        assert_eq!(verified_outcome(&report), "inconclusive");
    }
}

#[test]
fn shared_request_and_grading_contract() -> Result<()> {
    let cases: V = serde_json::from_str(include_str!("../../../test/prediction-contract.json"))?;
    for case in arr(&cases["requests"]) {
        let request = parse(&s(&case[0]).to_lowercase());
        assert_eq!(s(&request["request"]), s(&case[1]), "{case}");
    }
    assert_eq!(arr(&cases["windows"]).len(), WINDOWS.len());
    for case in arr(&cases["windows"]) {
        let name = s(&case[0]);
        let limit = n(&case[1]);
        let steps = n(&case[2]);
        for (elapsed, step, grade) in [
            (limit, steps, true),
            (limit + 1, steps, false),
            (-1, steps, false),
            (limit, steps - 1, false),
        ] {
            if step == 0 {
                continue;
            }
            let pending =
                json!([{"at":5,"steps":step-1,"base":"edit","refs":[],"picks":{(name):"search"}}]);
            let (scores, _) = forecast::settle(&pending, "edit", &json!([]), 5 + elapsed)?;
            assert_eq!(
                scores[name].is_array(),
                grade,
                "{case} at {elapsed}, step {step}"
            );
            if grade {
                assert_eq!(scores[name][0], json!([0, 1, limit]));
            }
        }
    }
    Ok(())
}

// File verification runs outside the writer lock. Recheck consent under
// that lock for all grant-dependent plans, including silent projections.
fn finalize_context(
    db: &Connection,
    project: &[u8],
    event: &mut V,
    packet: Option<String>,
) -> Result<Option<String>> {
    if !crate::predict::context_allowed(db, project)? {
        let fields = event.as_object_mut().ok_or("event")?;
        for field in [
            "context_v1",
            "context_v2",
            "projection",
            "proposed",
            "nn",
            "callers",
        ] {
            fields.remove(field);
        }
        return Ok(None);
    }
    if let Some(body) = &packet {
        event["context_sent"] = json!(true);
        event["context_bytes"] = json!(body.len());
    }
    Ok(packet)
}

#[test]
fn revocation_before_commit_discards_all_granted_plans() -> Result<()> {
    let mut db = Connection::open_in_memory()?;
    db.execute_batch("CREATE TABLE context_grants(project BLOB PRIMARY KEY)")?;
    db.execute("INSERT INTO context_grants VALUES(?)", [b"p".as_slice()])?;
    assert!(crate::predict::context_allowed(&db, b"p")?);
    db.execute("DELETE FROM context_grants", [])?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for packet in [None, Some(String::from("fixture"))] {
        let mut e = json!({"origin":"request","context_v1":1,"context_v2":13,"projection":[9,6,1],"callers":[["hash",true]],"nn":["hash"],"proposed":[["hash",9,false]]});
        assert_eq!(finalize_context(&tx, b"p", &mut e, packet)?, None);
        assert_eq!(e, json!({"origin":"request"}));
    }
    Ok(())
}
