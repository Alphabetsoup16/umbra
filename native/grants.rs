//! Re-evaluate existing approval fingerprints. A report never grants execution.
use crate::{
    Result,
    store::{Scope, git},
};
use rusqlite::{Connection, OptionalExtension};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, os::unix::fs::MetadataExt, path::Path};

pub fn canonical(data: &Value) -> String {
    match data {
        Value::Array(a) => format!(
            "[{}]",
            a.iter().map(canonical).collect::<Vec<_>>().join(", ")
        ),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", canonical(&json!(k)), canonical(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        Value::String(_) => {
            use std::fmt::Write;
            let mut s = String::new();
            for c in data.to_string().encode_utf16() {
                if c > 126 {
                    write!(s, "\\u{c:04x}").unwrap()
                } else {
                    s.push(c as u8 as char)
                }
            }
            s
        }
        _ => data.to_string(),
    }
}
pub(crate) fn hash(data: Value) -> String {
    format!("{:x}", Sha256::digest(canonical(&data)))
}
fn tool(path: &Path) -> Result<Value> {
    let meta = path.metadata()?;
    if !meta.is_file() || meta.mode() & 0o111 == 0 {
        return Err("invalid executable".into());
    }
    Ok(json!([
        meta.ino(),
        meta.size(),
        meta.mtime() * 1_000_000_000 + meta.mtime_nsec()
    ]))
}
pub(crate) fn platform() -> Result<String> {
    if !cfg!(target_os = "macos") {
        return Err("unsupported legacy grant platform".into());
    }
    let mut cmd = std::process::Command::new("/usr/bin/sw_vers");
    cmd.env_clear().arg("-productVersion");
    let out = crate::execute(cmd, std::time::Duration::from_secs(2))?;
    if out.code != 0 {
        return Err("missing system version".into());
    }
    let version = std::str::from_utf8(&out.stdout)?.trim();
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64-arm"
    } else {
        "x86_64-i386"
    };
    Ok(format!("macOS-{version}-{arch}-64bit-Mach-O"))
}
pub(crate) const TOOLS: &str =
    "/Applications/Rancher Desktop.app/Contents/Resources/resources/darwin/bin";
pub(crate) fn resource_key(key: &str, opts: &Value) -> Result<String> {
    if opts.is_null() || opts == &json!({}) {
        return Ok(key.into());
    }
    let mut tools = Vec::new();
    if opts.get("postgres").is_some() {
        for name in ["rdctl", "docker"] {
            tools.push(tool(&Path::new(TOOLS).join(name))?)
        }
    }
    Ok(hash(json!([
        key,
        opts,
        tools,
        include_str!("../src/test_resources.py"),
        include_str!("../src/checks.py")
    ])))
}
fn valid(scope: &Scope, profile: &str, grant: &Value) -> Result<bool> {
    let opts = &grant["resources"];
    if !opts.is_null() && opts != &json!({}) && grant["runtime"] != resource_key("", opts)? {
        return Ok(false);
    }
    let paths = grant["include"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if paths.is_empty() {
        return Ok(grant.get("head").is_none_or(|head| head == &scope.head));
    }
    let inputs = inputs(profile, paths)?;
    let program = identity(profile)?;
    let base = scoped_key(scope, profile, &inputs, &grant["targets"], &program)?;
    Ok(grant["key"] == resource_key(&base, opts)?)
}
pub(crate) fn inputs<'a>(profile: &str, paths: &'a [Value]) -> Result<BTreeSet<&'a str>> {
    if paths.is_empty() {
        return Ok(BTreeSet::new());
    }
    if paths.len() > 128 || !matches!(profile, "go" | "node") {
        return Err("invalid input path".into());
    }
    let mut inputs = BTreeSet::new();
    for p in paths {
        let p = p.as_str().ok_or("nonliteral input")?;
        if !literal(p)
            || p.split('/')
                .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"))
        {
            return Err("invalid input path".into());
        }
        inputs.insert(p);
    }
    if profile == "go" {
        inputs.extend(["go.mod", "go.sum", "go.work", "go.work.sum"])
    } else {
        inputs.extend([
            "package.json",
            "package-lock.json",
            "npm-shrinkwrap.json",
            "pnpm-lock.yaml",
            "yarn.lock",
        ])
    }
    Ok(inputs)
}
pub(crate) fn literal(p: &str) -> bool {
    !p.starts_with(['-', '/'])
        && p.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_@+./-".contains(&b))
}
pub(crate) fn identity(profile: &str) -> Result<Value> {
    if !matches!(profile, "go" | "node" | "python") {
        return Err("unknown profile".into());
    }
    let profile = if profile == "python" {
        "python3"
    } else {
        profile
    };
    let exe = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"]
        .iter()
        .map(|d| Path::new(d).join(profile))
        .find(|p| p.is_file())
        .ok_or("missing tool")?;
    let exe = if profile == "python3" {
        exe
    } else {
        exe.canonicalize()?
    };
    let identity = tool(&exe)?;
    let program = json!([exe, identity[1], identity[2], identity[0]]);
    Ok(program)
}
pub(crate) fn reporter(profile: &str) -> &'static str {
    if profile == "node" {
        include_str!("../src/node-report.mjs")
    } else {
        ""
    }
}
pub(crate) fn scoped_key(
    scope: &Scope,
    profile: &str,
    inputs: &BTreeSet<&str>,
    targets: &Value,
    program: &Value,
) -> Result<String> {
    let mut args = vec![
        "--no-replace-objects",
        "--literal-pathspecs",
        "ls-tree",
        "--full-tree",
        "-z",
        &scope.head,
        "--",
    ];
    args.extend(inputs.iter().copied());
    let trees = git(&scope.root, &args)?;
    let reporter = reporter(profile);
    let base = hash(json!([
        "scoped-1",
        profile,
        inputs,
        trees,
        targets,
        program,
        platform()?,
        include_str!("../src/languages.py"),
        reporter
    ]));
    if self_test(profile, targets, inputs.contains("test")) {
        // The self-test suite executes this binary. Its bytes are an approved input too.
        let digest = self_digest()?;
        return Ok(hash(json!([base, digest])));
    }
    Ok(base)
}
pub(crate) fn self_test(profile: &str, targets: &Value, test_dir: bool) -> bool {
    test_dir
        && profile == "node"
        && targets
            .as_array()
            .is_some_and(|a| a.iter().any(|v| v == "test/umbra.test.mjs"))
}
fn self_digest() -> Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(std::fs::read(std::env::current_exe()?)?)
    ))
}
pub(crate) fn decode(raw: &str) -> Result<Value> {
    if raw.is_empty() {
        return Ok(json!({}));
    }
    if raw.len() == 64 && raw.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(json!({"python":{"key":raw,"targets":[]}}));
    }
    Ok(serde_json::from_str(raw)?)
}
pub fn profiles(db: &Connection, scope: &Scope) -> Result<(Value, Vec<String>)> {
    let raw: Option<String> = db
        .query_row(
            "SELECT trusted FROM config WHERE project=?",
            [&scope.project],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    let Some(raw) = raw else {
        return Ok((json!({}), vec![]));
    };
    let grants = decode(&raw)?;
    let mut approved = Vec::new();
    let mut profiles = json!({});
    for (name, g) in grants.as_object().ok_or("invalid grant record")? {
        let current = valid(scope, name, g).unwrap_or(false);
        if current {
            approved.push(name.clone())
        }
        let mut entry = json!({"revision":g["head"],"targets":g["targets"],"current":current,"include":g.get("include").cloned().unwrap_or(json!([]))});
        for key in ["npm", "postgres"] {
            if let Some(val) = g["resources"].get(key) {
                entry[key] = val.clone()
            }
        }
        profiles[name] = entry;
    }
    Ok((profiles, approved))
}
#[test]
fn python_canonical_form() {
    assert_eq!(
        canonical(&json!(["a\tb\u{0}","é🚀",{"z":2,"a":true}])),
        r#"["a\tb\u0000", "\u00e9\ud83d\ude80", {"a": true, "z": 2}]"#
    );
}
