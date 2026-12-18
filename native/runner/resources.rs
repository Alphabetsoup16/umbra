//! Optional, explicitly authorized resources. No registry, installer, image
//! pull, cloud context or persistent database.
use super::*;
use regex_lite::Regex;
use sha2::{Digest, Sha512};
use std::collections::BTreeSet;

pub const IMAGE: &str =
    "postgres:16-alpine@sha256:f2f98726820d0342055351c6e9d36e705f5bfffb3dd53ff556325114b08afb6d";
const MAX: usize = 8 << 20;

fn sha512(integrity: &str) -> Result<String> {
    let data = integrity
        .strip_prefix("sha512-")
        .and_then(|s| s.strip_suffix("=="))
        .filter(|x| x.len() == 86)
        .ok_or("requires exact sha512 integrity")?;
    let mut bits = 0;
    let mut acc = 0u16;
    let mut sha = String::new();
    for b in data.bytes() {
        let x = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
            .iter()
            .position(|&c| c == b)
            .ok_or("invalid integrity")?;
        acc = (acc << 6) | x as u16;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            sha.push_str(&format!("{:02x}", acc >> bits));
            acc &= (1 << bits) - 1;
        }
    }
    if acc != 0 {
        return Err("invalid SHA512 padding".into());
    }
    Ok(sha)
}
pub fn pins(scope: &Scope, names: &[&str]) -> Result<Value> {
    let sorted = names.iter().copied().collect::<BTreeSet<_>>();
    if names.is_empty() || names.len() > 16 || sorted.len() != names.len() {
        return Err("select up to 16 distinct packages".into());
    }
    let mut cmd = store::git_command(&scope.root);
    cmd.env("GIT_NO_LAZY_FETCH", "1").args([
        "--no-replace-objects",
        "cat-file",
        "blob",
        &format!("{}:package-lock.json", scope.head),
    ]);
    let out = crate::execute_with_limit(cmd, Duration::from_secs(5), MAX)?;
    if out.code != 0 {
        return Err("missing npm lock".into());
    }
    let lock: Value = serde_json::from_slice(&out.stdout)?;
    if !matches!(lock["lockfileVersion"].as_u64(), Some(2 | 3)) || !lock["packages"].is_object() {
        return Err("requires committed npm lockfile v2 or v3".into());
    }
    let valid = Regex::new(r"^(?:@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*$")?;
    let semver = Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[a-zA-Z0-9.-]+)?$")?;
    let mut pins = vec![];
    for name in sorted {
        if !valid.is_match(name) {
            return Err("invalid package name".into());
        }
        let item = &lock["packages"][format!("node_modules/{name}")];
        if ["link", "hasInstallScript"]
            .iter()
            .any(|k| item.get(k).is_some_and(|v| v != false))
        {
            return Err("unsupported package link or install hook".into());
        }
        let version = item["version"]
            .as_str()
            .filter(|s| semver.is_match(s))
            .ok_or("invalid version")?;
        let file = name.rsplit('/').next().unwrap();
        if item["resolved"] != format!("https://registry.npmjs.org/{name}/-/{file}-{version}.tgz") {
            return Err("unsupported npm registry".into());
        }
        pins.push(json!([
            name,
            version,
            sha512(item["integrity"].as_str().ok_or("missing integrity")?)?
        ]));
    }
    Ok(json!(pins))
}
pub fn validate(scope: &Scope, profile: &str, resources: &Value) -> Result<()> {
    match profile {
        "go" if resources == &json!({"postgres":IMAGE}) => Ok(()),
        "node" => {
            let names = resources["npm"]
                .as_array()
                .ok_or("missing pins")?
                .iter()
                .map(|p| p[0].as_str().ok_or("invalid pin"))
                .collect::<std::result::Result<Vec<_>, _>>()?;
            if resources != &json!({"npm":pins(scope,&names)?}) {
                return Err("npm lock mismatch".into());
            }
            Ok(())
        }
        _ => Err("invalid resource".into()),
    }
}
fn text(field: &[u8]) -> Result<&str> {
    let len = field.iter().position(|b| *b == 0).unwrap_or(field.len());
    Ok(std::str::from_utf8(&field[..len])?)
}
fn octal(field: &[u8]) -> Result<usize> {
    Ok(usize::from_str_radix(text(field)?.trim(), 8)?)
}
// Deliberately support only plain tar directories and regular files.
// Reject extensions, links, devices, sparse files and nested packages.
fn unpack(mut bytes: &[u8], dest: &Path) -> Result<()> {
    for i in 0..=4096 {
        let header = bytes.get(..512).ok_or("truncated archive")?;
        if header.iter().all(|x| *x == 0) {
            if bytes.len() < 1024 || bytes.iter().any(|x| *x != 0) {
                return Err("invalid archive trailer".into());
            }
            return Ok(());
        }
        let sum: usize = header
            .iter()
            .enumerate()
            .map(|(i, b)| {
                if (148..156).contains(&i) {
                    32
                } else {
                    *b as usize
                }
            })
            .sum();
        if i == 4096 || sum != octal(&header[148..156])? {
            return Err("too many entries or invalid checksum".into());
        }
        let size = octal(&header[124..136])?;
        let mut name = text(&header[..100])?.to_owned();
        let prefix = text(&header[345..500])?;
        if !prefix.is_empty() {
            name = format!("{prefix}/{name}")
        }
        let dir = header[156] == b'5';
        if dir && name.ends_with('/') {
            name.pop();
        }
        let parts = name.split('/').collect::<Vec<_>>();
        if parts.first() != Some(&"package")
            || parts.len() > 32
            || parts.iter().any(|s| {
                matches!(
                    s.to_ascii_lowercase().as_str(),
                    "" | "." | ".." | "node_modules" | ".git"
                ) || s.contains('\\')
            })
        {
            return Err("unsafe package path".into());
        }
        bytes = &bytes[512..];
        if dir && size == 0 {
            continue;
        }
        if parts.len() < 2
            || !matches!(header[156], 0 | b'0')
            || name.to_ascii_lowercase().ends_with(".node")
        {
            return Err("unsupported package entry".into());
        }
        let contents = bytes.get(..size).ok_or("truncated package")?;
        write_file(&dest.join(parts[1..].join("/")), contents, false)?;
        bytes = bytes
            .get(size.next_multiple_of(512)..)
            .ok_or("invalid padding")?;
    }
    Err("invalid archive".into())
}
pub fn stage(user: &Path, pins: &Value, dir: &Path) -> Result<()> {
    let modules = dir.join("suite/node_modules");
    fs::create_dir(&modules)?;
    let mut left = 32 << 20;
    for pin in pins.as_array().ok_or("invalid npm pins")? {
        let name = pin[0].as_str().ok_or("invalid package name")?;
        let sha = pin[2]
            .as_str()
            .filter(|s| s.len() == 128 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("invalid npm integrity")?;
        let path = user
            .join(".npm/_cacache/content-v2/sha512")
            .join(&sha[..2])
            .join(&sha[2..4])
            .join(&sha[4..]);
        if path.canonicalize()? != path {
            return Err("expected ordinary archive".into());
        }
        let mut blob = vec![];
        regular(&path)?
            .take((MAX + 1) as u64)
            .read_to_end(&mut blob)?;
        if blob.len() > MAX
            || format!("{:x}", Sha512::digest(&blob)) != sha
            || !blob.starts_with(&[0x1f, 0x8b])
        {
            return Err("npm archive size or integrity mismatch".into());
        }
        let copy = dir.join("package.tgz");
        write_file(&copy, &blob, false)?;
        let mut cmd = Command::new("/usr/bin/gzip");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .current_dir("/")
            .arg("-dc");
        let raw = crate::execute_input(cmd, Duration::from_secs(5), left, regular(&copy)?.into())?;
        fs::remove_file(copy)?;
        if raw.code != 0 {
            return Err("invalid gzip".into());
        }
        left -= raw.stdout.len();
        let target = modules.join(name);
        fs::create_dir_all(target.parent().ok_or("invalid package name")?)?;
        fs::create_dir(&target)?;
        unpack(&raw.stdout, &target)?;
        let meta: Value = serde_json::from_slice(&fs::read(target.join("package.json"))?)?;
        if meta["name"] != name || meta["version"] != pin[1] {
            return Err("unexpected package identity".into());
        }
        for k in [
            "dependencies",
            "optionalDependencies",
            "peerDependencies",
            "bundledDependencies",
            "bundleDependencies",
        ] {
            let v = &meta[k];
            if !(v.is_null()
                || v.as_object().is_some_and(|o| o.is_empty())
                || v.as_array().is_some_and(|a| a.is_empty()))
            {
                return Err("only standalone packages supported".into());
            }
        }
    }
    Ok(())
}

pub(super) fn postgres<T>(
    user: &Path,
    pulse: &dyn Fn(bool) -> Result<()>,
    test: impl FnOnce(&str) -> Result<T>,
) -> Result<T> {
    let mut cmd = Command::new("/usr/bin/getconf");
    cmd.env_clear().arg("DARWIN_USER_TEMP_DIR");
    let out = crate::execute(cmd, Duration::from_secs(2))?;
    let dir = PathBuf::from(std::str::from_utf8(&out.stdout)?.trim());
    if out.code != 0 || !dir.is_absolute() {
        return Err("Rancher lock unavailable".into());
    }
    let lock = dir.join("poppy-test-rancher.lock");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&lock)
        .map_err(|_| "Rancher test lock busy, retry later")?;
    let call = |args: &[&str],
                timeout: u64,
                clean: bool,
                password: Option<&str>|
     -> Result<Option<String>> {
        let mut cmd = match args[0] {
            "docker" => {
                let mut c = Command::new(Path::new(grants::TOOLS).join("docker"));
                c.args([
                    "--host",
                    &format!("unix://{}/.rd/docker.sock", user.display()),
                ]);
                c
            }
            "rdctl" => Command::new(Path::new(grants::TOOLS).join("rdctl")),
            "pgrep" => Command::new("/usr/bin/pgrep"),
            _ => return Err("unexpected service".into()),
        };
        cmd.current_dir("/")
            .env_clear()
            .env("HOME", user)
            .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
            .args(&args[1..]);
        if let Some(secret) = password {
            cmd.env("POSTGRES_PASSWORD", secret);
        }
        let (code, bytes) =
            execution::supervised(cmd, false, Duration::from_secs(timeout), 1 << 20, &|| {
                if clean {
                    let _ = pulse(true);
                    Ok(())
                } else {
                    pulse(false)
                }
            })?;
        if code == 0 {
            Ok(Some(String::from_utf8(bytes)?.trim().to_owned()))
        } else {
            Ok(None)
        }
    };
    let result = lifecycle(call, test);
    fs::remove_dir(lock)?;
    result
}

fn lifecycle<T>(
    call: impl Fn(&[&str], u64, bool, Option<&str>) -> Result<Option<String>>,
    test: impl FnOnce(&str) -> Result<T>,
) -> Result<T> {
    let name = format!("umbra-test-{}", random(16)?);
    let mut owned = false;
    let mut launched = false;
    let info = ["docker", "info", "--format", "{{.Name}}"];
    let run = |args: &[&str]| call(args, 10, false, None);
    let result = (|| -> Result<T> {
        if run(&info)?.is_none() {
            if run(&["rdctl", "list-settings"])?.is_none()
                && run(&["pgrep", "-x", "Rancher Desktop"])?.is_none()
            {
                call(&["rdctl", "start"], 45, false, None)?.ok_or("Rancher unavailable")?;
                owned = true;
            }
            for i in 0..90 {
                if run(&info)?.is_some_and(|s| !s.is_empty()) {
                    break;
                }
                if i == 89 {
                    return Err("Rancher readiness timeout".into());
                }
                thread::sleep(Duration::from_secs(1))
            }
        }
        let password = random(24)?;
        launched = true;
        call(
            &[
                "docker",
                "run",
                "--pull=never",
                "--name",
                &name,
                "--rm",
                "-d",
                "-p",
                "127.0.0.1::5432",
                "--tmpfs",
                "/var/lib/postgresql/data:rw,size=512m",
                "-e",
                "POSTGRES_PASSWORD",
                "--health-cmd=pg_isready -h 127.0.0.1 -U postgres",
                "--health-interval=1s",
                "--health-timeout=2s",
                "--health-retries=30",
                IMAGE,
            ],
            25,
            false,
            Some(&password),
        )?
        .ok_or("cached PostgreSQL unavailable")?;
        for i in 0..35 {
            if run(&[
                "docker",
                "inspect",
                "--format",
                "{{.State.Health.Status}}",
                &name,
            ])?
            .as_deref()
                == Some("healthy")
            {
                break;
            }
            if i == 34 {
                return Err("PostgreSQL readiness timeout".into());
            }
            thread::sleep(Duration::from_secs(1));
        }
        let address = run(&["docker", "port", &name, "5432/tcp"])?.ok_or("missing port")?;
        let port = address
            .strip_prefix("127.0.0.1:")
            .and_then(|p| p.parse::<u16>().ok())
            .filter(|p| *p > 0)
            .ok_or("expected loopback port")?;
        test(&format!(
            "postgres://postgres:{password}@127.0.0.1:{port}/postgres?sslmode=disable"
        ))
    })();
    if launched
        && call(&["docker", "rm", "-f", &name], 20, true, None)?.is_none()
        && call(
            &["docker", "ps", "-aq", "--filter", &format!("name={name}")],
            10,
            true,
            None,
        )?
        .as_deref()
            != Some("")
    {
        return Err("test database cleanup incomplete".into());
    }
    if owned && call(&["docker", "ps", "-q"], 10, true, None)?.as_deref() == Some("") {
        call(&["rdctl", "shutdown"], 60, true, None)?.ok_or("Rancher shutdown failed")?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    #[test]
    fn lifecycle_fences_ownership_and_removes_only_disposable_database() {
        for (running, busy, port, shutdown, should_run) in [
            (false, Some(""), "127.0.0.1:23456", true, true),
            (true, Some(""), "127.0.0.1:23456", false, true),
            (false, Some("other"), "127.0.0.1:23456", false, true),
            (false, None, "127.0.0.1:23456", false, true),
            (false, Some(""), "0.0.0.0:5432", true, false),
            (false, Some(""), "127.0.0.1:65536", true, false),
        ] {
            let ready = Cell::new(running);
            let invoked = Cell::new(false);
            let actions = RefCell::new(Vec::new());
            let database = RefCell::new(String::new());
            let result: Result<()> = lifecycle(
                |args, _, clean, password| {
                    let kind = args[1];
                    actions.borrow_mut().push(kind.to_owned());
                    assert_eq!(clean, matches!(kind, "rm" | "shutdown" | "ps"));
                    assert_eq!(password.is_some(), kind == "run");
                    Ok(match kind {
                        "info" => ready.get().then(|| "local".into()),
                        "start" => {
                            ready.set(true);
                            Some("ok".into())
                        }
                        "inspect" => Some("healthy".into()),
                        "run" => {
                            for flag in ["--pull=never", "127.0.0.1::5432", "--tmpfs", IMAGE] {
                                assert!(args.contains(&flag))
                            }
                            let id = args[args.iter().position(|&s| s == "--name").unwrap() + 1];
                            assert!(id.starts_with("umbra-test-"));
                            database.replace(id.to_owned());
                            Some("started".into())
                        }
                        "rm" => {
                            assert_eq!(args.last().unwrap(), &database.borrow().as_str());
                            Some("removed".into())
                        }
                        "ps" => busy.map(str::to_owned),
                        "port" => Some(port.to_owned()),
                        "shutdown" => Some("stopped".into()),
                        _ => None,
                    })
                },
                |url| {
                    invoked.set(true);
                    assert!(url.contains("@127.0.0.1:23456"));
                    Err("test failed".into())
                },
            );
            assert!(result.is_err());
            assert_eq!(invoked.get(), should_run);
            let log = actions.borrow();
            assert_eq!(log.iter().filter(|s| *s == "rm").count(), 1);
            assert_eq!(log.iter().any(|s| s == "shutdown"), shutdown);
        }
    }
    #[test]
    fn npm_digest_is_exact() {
        assert_eq!(
            sha512(&format!("sha512-{}==", "A".repeat(86))).unwrap(),
            "00".repeat(64)
        );
        for input in ["sha512-AAAA==", "sha256-", "sha512-!"] {
            assert!(sha512(input).is_err())
        }
    }
    fn archive(name: &str, kind: u8) -> Vec<u8> {
        let mut data = vec![0; 2048];
        data[..name.len()].copy_from_slice(name.as_bytes());
        data[124..136].copy_from_slice(b"00000000001\0");
        data[156] = kind;
        let sum = data[..512].iter().map(|&c| c as usize).sum::<usize>() + 8 * 32;
        data[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        data[512] = b'x';
        data
    }
    #[test]
    fn tar_accepts_regular_files_only() {
        let tmp = Scratch::new().unwrap();
        let dest = tmp.0.join("suite");
        let safe = archive("package/index.js", b'0');
        unpack(&safe, &dest).unwrap();
        assert_eq!(fs::read(dest.join("index.js")).unwrap(), b"x");
        assert!(unpack(&safe, &dest).is_err());
        for path in [
            "package/../bad",
            "package/.git/test",
            "/package/absolute",
            "package/node_modules/nested",
            "package/compiled.node",
            "package/back\\slash",
        ] {
            assert!(unpack(&archive(path, b'0'), &dest).is_err());
        }
        for &kind in b"123xSL" {
            assert!(unpack(&archive("package/link", kind), &dest).is_err())
        }
        assert!(!tmp.0.join("bad").exists());
    }
}
