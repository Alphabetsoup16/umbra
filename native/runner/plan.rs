//! Validate the exact snapshot and derive compatible, content-bound grants.
use super::*;
use crate::{
    grants::{hash, identity, inputs, literal, platform, reporter, resource_key, scoped_key},
    store::{git, git_command},
};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    os::unix::fs::PermissionsExt,
};

pub const GO_ARGS: [&str; 6] = [
    "test",
    "-json",
    "-mod=readonly",
    "-count=1",
    "-p=2",
    "-timeout=90s",
];
pub const NODE_ARGS: [&str; 2] = ["--test", "--test-concurrency=2"];
pub fn unittest() -> &'static str {
    include_str!("../../src/checks.py")
        .split_once("RUNNER = \"\"\"")
        .unwrap()
        .1
        .split_once("\"\"\"")
        .unwrap()
        .0
}
struct Entry {
    oid: String,
    bytes: usize,
    executable: bool,
}
pub struct Plan {
    pub grant: Value,
    pub program: Value,
    files: BTreeMap<String, Entry>,
}
fn path_valid(path: &str) -> bool {
    !path
        .split('/')
        .any(|s| matches!(s, "" | "." | "..") || s.eq_ignore_ascii_case(".git"))
}
fn go_target(target: &str) -> bool {
    matches!(target, "." | "./...")
        || target
            .strip_prefix("./")
            .is_some_and(|p| literal(p) && path_valid(p) && !p.split('/').any(|s| s == "..."))
}
impl Plan {
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }
    pub fn new(scope: &Scope, profile: &str, request: &Value, dest: Option<&Path>) -> Result<Self> {
        let root = &scope.root;
        let head = &scope.head;
        let python = profile == "python";
        let mut status = vec!["status", "--porcelain", "--untracked-files=all"];
        if python {
            status.push("--ignored")
        }
        if git(root, &["rev-parse", "HEAD"])? != *head || !git(root, &status)?.is_empty() {
            return Err("requires clean checkout".into());
        }
        let program = identity(profile)?;
        let paths = request
            .get("include")
            .map(|p| p.as_array().ok_or("invalid inputs"))
            .transpose()?
            .map_or(&[][..], Vec::as_slice);
        let selected = inputs(profile, paths)?;
        let mut args = vec![
            "--no-replace-objects",
            "--literal-pathspecs",
            "ls-tree",
            "-rlz",
            head,
            "--",
        ];
        args.extend(selected.iter().copied());
        let mut cmd = git_command(root);
        cmd.env("GIT_NO_LAZY_FETCH", "1").args(args);
        let out = crate::execute_with_limit(cmd, Duration::from_secs(10), 8 << 20)?;
        if out.code != 0 {
            return Err("snapshot inventory failed".into());
        }
        let mut files = BTreeMap::new();
        let mut size = 0usize;
        let mut py_inputs = vec![];
        for row in std::str::from_utf8(&out.stdout)?.split_terminator('\0') {
            let (info, name) = row.split_once('\t').ok_or("bad tree")?;
            let parts = info.split_whitespace().collect::<Vec<_>>();
            let [mode, "blob", oid, len] = parts.as_slice() else {
                return Err("requires regular tracked files".into());
            };
            if !matches!(*mode, "100644" | "100755") || !path_valid(name) {
                return Err("unsafe snapshot path".into());
            }
            if profile == "node"
                && name
                    .split('/')
                    .any(|s| s.eq_ignore_ascii_case("node_modules"))
            {
                return Err("exclude tracked node_modules from Node check inputs".into());
            }
            let bytes = len.parse::<usize>()?;
            size = size.checked_add(bytes).ok_or("size overflow")?;
            if files.len() >= 12000 || size > 128 << 20 {
                return Err("tracked snapshot exceeds limit".into());
            }
            if python {
                if files.len() >= 1000 || size > 8 << 20 || *mode != "100644" {
                    return Err("unsupported Python snapshot".into());
                }
                let path = root.join(name);
                if path.canonicalize()? != path {
                    return Err("symlink in input".into());
                }
                let mut data = Vec::new();
                let file = regular(&path)?;
                let meta = file.metadata()?;
                if meta.permissions().mode() & 0o111 != 0 || meta.len() != bytes as u64 {
                    return Err("requires ordinary tracked files".into());
                }
                file.take(bytes as u64 + 1).read_to_end(&mut data)?;
                if data.len() != bytes {
                    return Err("file changed".into());
                }
                py_inputs.push((name, format!("{:x}", Sha256::digest(&data))));
                if let Some(dir) = dest {
                    write_file(&dir.join(name), &data, false)?;
                }
            }
            files.insert(
                name.to_owned(),
                Entry {
                    oid: oid.to_string(),
                    bytes,
                    executable: *mode == "100755",
                },
            );
        }
        for path in paths {
            let path = path.as_str().ok_or("invalid input")?;
            let prefix = format!("{path}/");
            if !files.contains_key(path) && !files.keys().any(|s| s.starts_with(&prefix)) {
                return Err("missing approved input".into());
            }
        }
        let mut targets: Vec<String> = serde_json::from_value(request["targets"].clone())?;
        match profile {
            "python" => {
                if !targets.is_empty() {
                    return Err("python uses unittest discovery".into());
                }
            }
            "go" => {
                if !files.contains_key("go.mod") {
                    return Err("Go requires a root go.mod".into());
                }
                if targets.is_empty() {
                    targets.push("./...".into())
                }
                if !targets.iter().all(|x| go_target(x)) {
                    return Err("use local Go packages".into());
                }
            }
            "node" => {
                let test = regex_lite::Regex::new(
                    r"(?:^|/)(?:[^/]+\.(?:test|spec)|test|test-[^/]+)\.[cm]?js$",
                )?;
                if targets.is_empty() {
                    targets.extend(files.keys().filter(|n| test.is_match(n)).cloned())
                }
                if targets.is_empty()
                    || targets
                        .iter()
                        .any(|p| !files.contains_key(p) || !literal(p) || !test.is_match(p))
                {
                    return Err("select tracked Node test files".into());
                }
            }
            _ => return Err("unknown test runtime".into()),
        }
        if targets.len() > 256 || targets.iter().collect::<BTreeSet<_>>().len() != targets.len() {
            return Err("too many or duplicate targets".into());
        }
        let key = if python {
            let mut cmd = Command::new(program[0].as_str().ok_or("missing Python")?);
            let probe = concat!(
                "import sys,json,os,platform;",
                "print(json.dumps([sys.executable,sys.version,platform.platform(),",
                "os.stat(sys.executable).st_mtime_ns]))"
            );
            cmd.current_dir("/")
                .env_clear()
                .env("PATH", "/usr/bin:/bin")
                .args(["-ISB", "-c", probe]);
            let out = crate::execute(cmd, Duration::from_secs(4))?;
            if out.code != 0 {
                return Err("Python metadata unavailable".into());
            }
            let py: Value = serde_json::from_slice(&out.stdout)?;
            hash(json!([
                head,
                py_inputs,
                unittest(),
                py[0],
                py[1],
                py[2],
                py[3],
                "isolated-v1"
            ]))
        } else if !selected.is_empty() {
            scoped_key(scope, profile, &selected, &json!(targets), &program)?
        } else {
            // An embedded reporter has no machine-specific install path. Older
            // Node grants named the script beneath the source checkout. When
            // running there, compare its old name as data only, never load it.
            let tree = git(root, &["rev-parse", &format!("{head}^{{tree}}")])?;
            let os = platform()?;
            let compute = |reporter_path: &str| {
                let args = if profile == "go" {
                    json!(GO_ARGS)
                } else {
                    json!([
                        NODE_ARGS[0],
                        NODE_ARGS[1],
                        format!("--test-reporter={reporter_path}")
                    ])
                };
                hash(json!([
                    "offline-1",
                    profile,
                    head,
                    tree,
                    targets,
                    program,
                    args,
                    os,
                    include_str!("../../src/languages.py"),
                    reporter(profile)
                ]))
            };
            let mut key = compute("node-report.mjs");
            if profile == "node"
                && request.get("key").is_some()
                && request["key"] != resource_key(&key, &request["resources"])?
            {
                let exe = std::env::current_exe()?;
                for parent in exe.ancestors().skip(1).take(4) {
                    let old = compute(&parent.join("src/node-report.mjs").to_string_lossy());
                    if request["key"] == resource_key(&old, &request["resources"])? {
                        key = old;
                        break;
                    }
                }
            }
            key
        };
        let resources = &request["resources"];
        let mut grant = json!({"key":resource_key(&key,resources)?,"head":head,"targets":targets});
        if !paths.is_empty() {
            grant["include"] = json!(paths)
        }
        if !resources.is_null() && resources != &json!({}) {
            resources::validate(scope, profile, resources)?;
            grant["resources"] = resources.clone();
            grant["runtime"] = json!(resource_key("", resources)?);
        }
        Ok(Self {
            grant,
            program,
            files,
        })
    }
    // Read exact objects, never run checkout filters or materialize ignored files.
    pub fn materialize(
        &self,
        scope: &Scope,
        dest: &Path,
        pulse: &dyn Fn() -> Result<()>,
    ) -> Result<()> {
        let mut child = git_command(&scope.root)
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut input = child.stdin.take().unwrap();
        let mut output = BufReader::new(child.stdout.take().unwrap());
        let result = (|| -> Result<()> {
            for (i, (name, entry)) in self.files.iter().enumerate() {
                if i % 256 == 0 {
                    pulse()?
                }
                writeln!(input, "{}", entry.oid)?;
                input.flush()?;
                let mut header = String::new();
                output.read_line(&mut header)?;
                if header != format!("{} blob {}\n", entry.oid, entry.bytes) {
                    return Err("missing snapshot blob".into());
                }
                let mut blob = vec![0; entry.bytes + 1];
                output.read_exact(&mut blob)?;
                if blob.pop() != Some(b'\n') {
                    return Err("incomplete snapshot".into());
                }
                write_file(&dest.join(name), &blob, entry.executable)?;
            }
            Ok(())
        })();
        drop(input);
        if result.is_err() {
            let _ = child.kill();
        }
        let status = child.wait()?;
        result?;
        if !status.success() {
            return Err("snapshot failed".into());
        }
        Ok(())
    }
}
#[test]
fn local_packages_only() {
    for t in ["./...", "./one/two", "."] {
        assert!(go_target(t))
    }
    for t in [
        "../other",
        "./../other",
        "./other/...",
        "./.git",
        "./",
        "./-v",
        "./foo/.../bar",
        "./a*",
    ] {
        assert!(!go_target(t))
    }
}
