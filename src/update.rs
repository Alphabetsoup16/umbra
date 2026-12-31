//! On-demand stable releases. No update work runs in client hooks.
use crate::{Result, setup, subprocess};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

const TAP: &str = "alphabetsoup16/tap/umbra";
const MAX: usize = 16 * 1024 * 1024;
const VERSION: &str = env!("CARGO_PKG_VERSION");

fn version(s: &str) -> Result<[u32; 3]> {
    let mut words = s.split('.');
    let mut out = [0; 3];
    for n in &mut out {
        let part = words.next().ok_or("Missing release version")?;
        *n = part.parse()?;
        if n.to_string() != part {
            return Err("Expected a stable release".into());
        }
    }
    if words.next().is_some() {
        return Err("Expected a stable release".into());
    }
    Ok(out)
}

fn tool(path: &Path) -> Command {
    let mut cmd = Command::new(path);
    cmd.current_dir("/")
        .env_clear()
        .env("PATH", "/usr/bin:/bin");
    cmd
}

fn tap_version(formula: &str) -> Result<&str> {
    let v = formula
        .lines()
        .find_map(|line| line.trim().strip_prefix("version \"")?.strip_suffix('"'))
        .ok_or("Missing tap version")?;
    version(v)?;
    Ok(v)
}

fn fetch(url: &str, limit: usize) -> Result<Vec<u8>> {
    let mut cmd = tool(Path::new("/usr/bin/curl"));
    cmd.args([
        "-q",
        "-fsS",
        "--globoff",
        "--proto",
        "=https",
        "--connect-timeout",
        "5",
        "--max-time",
        "25",
        "--max-filesize",
        &limit.to_string(),
        url,
    ]);
    let out = subprocess::execute_with_limit(cmd, Duration::from_secs(30), limit)?;
    if out.code != 0 {
        return Err("Could not reach the release service. Check your connection and retry.".into());
    }
    Ok(out.stdout)
}

struct Wheel {
    name: String,
    url: String,
    digest: String,
}
impl Wheel {
    fn parse(meta: &Value, v: &str) -> Result<Self> {
        version(v)?;
        let name = format!("umbra_cli-{v}-py3-none-macosx_13_0_arm64.whl");
        let file = meta["urls"]
            .as_array()
            .and_then(|urls| {
                urls.iter()
                    .find(|f| f["filename"] == name && f["yanked"] == false)
            })
            .ok_or("No compatible stable wheel found")?;
        let url = file["url"].as_str().unwrap_or_default();
        let digest = file["digests"]["sha256"].as_str().unwrap_or_default();
        if !url.starts_with("https://files.pythonhosted.org/packages/")
            || !url.ends_with(&format!("/{name}"))
            || !url
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b":/._-".contains(&b))
            || digest.len() != 64
            || !digest.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err("Invalid PyPI artifact metadata".into());
        }
        Ok(Self {
            name,
            url: url.into(),
            digest: digest.into(),
        })
    }

    fn stage(&self, dir: &Path, data: &[u8]) -> Result<PathBuf> {
        if format!("{:x}", Sha256::digest(data)) != self.digest {
            return Err("Wheel checksum mismatch. Installation unchanged.".into());
        }
        let path = dir.join(&self.name);
        fs::write(&path, data)?;
        Ok(path)
    }
}

fn verify(path: &Path, v: &str) -> Result<()> {
    let mut cmd = tool(path);
    cmd.arg("--version");
    let out = subprocess::execute_with_limit(cmd, Duration::from_secs(5), 1024)?;
    if out.code != 0 || out.stdout != format!("umbra {v}\n").as_bytes() {
        return Err("Installed version check failed".into());
    }
    Ok(())
}

fn standalone(wheel: &Path, exe: &Path, v: &str, running: &fs::Metadata) -> Result<()> {
    let candidate = wheel.with_file_name("umbra-native");
    let mut unzip = tool(Path::new("/usr/bin/unzip"));
    unzip
        .arg("-p")
        .arg(wheel)
        .arg(format!("umbra_cli-{v}.data/scripts/umbra"));
    let out = subprocess::execute_with_limit(unzip, Duration::from_secs(10), MAX)?;
    if out.code != 0 || out.stdout.is_empty() {
        return Err("Invalid Umbra wheel".into());
    }
    fs::write(&candidate, out.stdout)?;
    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o700))?;
    let mut sign = tool(Path::new("/usr/bin/codesign"));
    sign.args(["--verify", "--strict"]).arg(&candidate);
    if subprocess::execute(sign, Duration::from_secs(10))?.code != 0 {
        return Err("Invalid binary signature".into());
    }
    verify(&candidate, v)?;
    let old = fs::symlink_metadata(exe)?;

    if old.ino() != running.ino() || old.dev() != running.dev() {
        return Err("Installation changed. Retry update.".into());
    }
    // A hard link keeps the previous executable available through the final smoke test.
    let backup = wheel.with_file_name("previous");
    fs::hard_link(exe, &backup)?;
    if let Err(e) = fs::rename(candidate, exe) {
        fs::remove_file(backup)?;
        return Err(e.into());
    }
    if let Err(e) = verify(exe, v) {
        fs::rename(backup, exe)?;
        return Err(e);
    }
    fs::remove_file(backup)?;
    Ok(())
}

struct Stage(PathBuf);
impl Drop for Stage {
    fn drop(&mut self) {
        // A failed rollback must never discard the last good executable.
        if self.0.join("previous").try_exists().unwrap_or(true) {
            eprintln!("Previous executable preserved in {:?}", self.0);
        } else if fs::remove_dir_all(&self.0).is_err() {
            eprintln!("Review remaining update files in {:?}", self.0);
        }
    }
}

pub(crate) fn run(home: &Path, args: &[&str]) -> Result<()> {
    let apply = match args {
        ["--check"] => false,
        [] | ["--apply"] => true,
        _ => return Err("Usage: umbra update [--check]".into()),
    };
    setup::validate_home(home)?;
    let exe = setup::installation(home, false)?;
    let running = fs::metadata(&exe)?;
    let brew = exe == Path::new("/opt/homebrew/opt/umbra/bin/umbra");
    let pip = exe == home.join(".local/share/umbra-cli/bin/umbra");
    let channel = if brew {
        "Homebrew"
    } else if pip {
        "PyPI"
    } else {
        "Standalone"
    };
    println!("{channel} · Umbra {VERSION}");
    let (latest, wheel) = if brew {
        let formula = String::from_utf8(fetch(
            "https://raw.githubusercontent.com/Alphabetsoup16/homebrew-tap/main/Formula/umbra.rb",
            256 * 1024,
        )?)?;
        let v = tap_version(&formula)?;
        (v.to_owned(), None)
    } else {
        if !cfg!(all(target_os = "macos", target_arch = "aarch64")) {
            return Err("Use a reviewed source build on this platform.".into());
        }
        let meta: Value =
            serde_json::from_slice(&fetch("https://pypi.org/pypi/umbra-cli/json", 1024 * 1024)?)?;
        let v = meta["info"]["version"]
            .as_str()
            .ok_or("Missing PyPI version")?;
        (v.to_owned(), Some(Wheel::parse(&meta, v)?))
    };
    if version(&latest)? <= version(VERSION)? {
        println!("No upgrade needed. Latest published version is {latest}.");
        return Ok(());
    }
    println!("Upgrade available · {VERSION} → {latest}");
    if !apply {
        println!("Run umbra update to upgrade this installation.");
        return Ok(());
    }
    if let Some(wheel) = wheel {
        let dir = exe.parent().unwrap().join(".umbra-update");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&dir)
            .map_err(|e| {
                format!("Cannot stage update. Check for an interrupted or running update. {e}")
            })?;
        let stage = Stage(dir);
        let path = wheel.stage(&stage.0, &fetch(&wheel.url, MAX)?)?;
        if pip {
            if !home.join(".local/share/umbra-cli/pyvenv.cfg").is_file() {
                return Err(
                    "Missing Python virtual environment. Review the PyPI installation.".into(),
                );
            }
            let mut cmd = tool(&exe.with_file_name("python"));
            cmd.args([
                "-I",
                "-m",
                "pip",
                "--isolated",
                "--require-virtualenv",
                "--disable-pip-version-check",
                "install",
                "--no-index",
                "--no-deps",
                "--upgrade",
            ])
            .arg(path);
            if !cmd.status()?.success() {
                return Err("pip upgrade failed".into());
            }
        } else {
            standalone(&path, &exe, &latest, &running)?;
        }
    } else {
        for args in [&["update"][..], &["upgrade", TAP]] {
            if !Command::new("/opt/homebrew/bin/brew")
                .current_dir("/")
                .args(args)
                .status()?
                .success()
            {
                return Err("Homebrew upgrade failed".into());
            }
        }
    }
    if brew || pip {
        verify(&exe, &latest)?;
    }
    println!(
        "Upgraded to {latest}. Run umbra doctor --setup and review any stale shared test approvals."
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_stable_versions() {
        assert_eq!(tap_version("  version \"6.10.0\"").unwrap(), "6.10.0");
        assert!(tap_version("version \"6.2.0-rc\"").is_err());
        assert!(version("6.10.0").unwrap() > version("6.9.99").unwrap());
        for s in [
            "",
            "6",
            "6.1",
            "06.1.0",
            "6.+1.0",
            "6.1.0.0",
            "6.1.1rc1",
            "6.1.1/other",
        ] {
            assert!(version(s).is_err());
        }
    }

    #[test]
    fn wheel_requires_exact_publisher_artifact_and_digest() -> Result<()> {
        let name = "umbra_cli-6.2.0-py3-none-macosx_13_0_arm64.whl";
        let url = format!("https://files.pythonhosted.org/packages/fixture/{name}");
        let mut meta = serde_json::json!({"urls":[{"filename":name,"url":url,"yanked":false,"digests":{"sha256":"a".repeat(64)}}]});
        let w = Wheel::parse(&meta, "6.2.0")?;
        assert!(
            w.stage(Path::new("absent"), b"corrupt")
                .unwrap_err()
                .to_string()
                .contains("checksum")
        );
        assert!(Wheel::parse(&meta, "6.2.1").is_err());
        meta["urls"][0]["yanked"] = true.into();
        assert!(Wheel::parse(&meta, "6.2.0").is_err());
        meta["urls"][0]["yanked"] = false.into();
        for bad in [
            format!("https://files.pythonhosted.org.invalid/packages/{name}"),
            format!("http://files.pythonhosted.org/packages/{name}"),
            format!("{url}?/{name}"),
        ] {
            meta["urls"][0]["url"] = bad.into();
            assert!(Wheel::parse(&meta, "6.2.0").is_err());
        }
        Ok(())
    }
}
