//! Read exact pins locally. Only --public can query the advisory service.
use crate::{
    Result,
    store::{digest, now, uid},
};
use regex_lite::Regex;
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    fs::{self, OpenOptions},
    io::{Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::Path,
    process::Command,
    time::Duration,
};
const LIMIT: u64 = 524288;
const NAME: &str = r"(?:@[a-z0-9._-]+/)?[A-Za-z0-9][A-Za-z0-9._/-]{0,159}";
const VERSION: &str = r"[0-9][0-9a-zA-Z.+_-]{0,95}";
type Pin = (String, String, String);
fn identity(eco: &str, name: &str, version: &str) -> Result<Pin> {
    let canonical = if eco == "PyPI" {
        Regex::new("[-_.]+")?
            .replace_all(name, "-")
            .to_ascii_lowercase()
    } else {
        name.to_owned()
    };
    Ok((eco.into(), canonical, version.into()))
}
fn read(path: &Path, cache: bool) -> Result<Option<Vec<u8>>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let m = file.metadata()?;
    if !m.is_file() || cache && (m.nlink() != 1 || m.uid() != uid() || m.mode() & 0o077 != 0) {
        return Err("unsafe advisory input".into());
    }
    let limit = if cache { LIMIT } else { 8 * 1024 * 1024 };
    let mut body = Vec::new();
    file.take(limit + 1).read_to_end(&mut body)?;
    if body.len() as u64 > limit {
        return Err("advisory input too large".into());
    }
    Ok(Some(body))
}
fn inventory(dir: &Path) -> Result<(BTreeSet<Pin>, usize)> {
    let mut pins = BTreeSet::new();
    let mut gaps = 0;
    let name = Regex::new(&format!("^{NAME}$"))?;
    let version = Regex::new(&format!("^{VERSION}$"))?;
    if let Some(bytes) = read(&dir.join("package-lock.json"), false)? {
        let lock: Value = serde_json::from_slice(&bytes)?;
        if !matches!(lock["lockfileVersion"].as_u64(), Some(2 | 3)) {
            return Err("unsupported lockfile".into());
        }
        for (path, item) in lock["packages"].as_object().ok_or("missing packages")? {
            if path.is_empty() {
                continue;
            }
            let Some((_, path_name)) = path.rsplit_once("node_modules/") else {
                gaps += 1;
                continue;
            };
            let key = item["name"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(path_name);
            let v = item["version"].as_str().unwrap_or_default();
            if item["link"] == true || !name.is_match(key) || !version.is_match(v) {
                gaps += 1;
                continue;
            }
            pins.insert(identity("npm", key, v)?);
        }
    }
    for (file, eco, pattern) in [
        (
            "requirements.txt",
            "PyPI",
            format!(r"^({NAME})\s*==\s*({VERSION})$"),
        ),
        (
            "go.mod",
            "Go",
            format!(r"^(?:require\s+)?({NAME})\s+v({VERSION})$"),
        ),
    ] {
        let Some(bytes) = read(&dir.join(file), false)? else {
            continue;
        };
        let body = std::str::from_utf8(&bytes)?;
        let go = eco == "Go";
        if go && Regex::new(r"(?m)^\s*(replace|exclude)\b")?.is_match(body) {
            gaps += 1;
            continue;
        }
        let pin = Regex::new(&pattern)?;
        let mut block = false;
        let open = Regex::new(r"^require\s*\($")?;
        for line in body.lines() {
            let text = line
                .split(if go { "//" } else { "#" })
                .next()
                .unwrap_or_default()
                .trim();
            if text.is_empty() {
                continue;
            }
            if go {
                if open.is_match(text) {
                    block = true;
                    continue;
                }
                if text == ")" {
                    block = false;
                    continue;
                }
                if !block && text.split_whitespace().next() != Some("require") {
                    continue;
                }
            }
            if let Some(c) = pin.captures(text) {
                pins.insert(identity(eco, &c[1], &c[2])?);
            } else {
                gaps += 1
            }
        }
    }
    Ok((pins, gaps))
}
fn fresh(row: &Value, at: i64) -> bool {
    row["time"]
        .as_i64()
        .is_some_and(|t| t <= at && t > at - 86400)
}
fn load(path: &Path) -> Result<Value> {
    match read(path, true)? {
        Some(b) => Ok(serde_json::from_slice(&b)?),
        None => Ok(Value::Null),
    }
}
fn ids(v: &Value, re: &Regex) -> Result<Vec<String>> {
    v.as_array()
        .ok_or("invalid advisory list")?
        .iter()
        .map(|x| {
            x.as_str()
                .filter(|s| re.is_match(s))
                .map(str::to_owned)
                .ok_or_else(|| "invalid advisory ID".into())
        })
        .collect()
}
fn save(path: &Path, data: &Value) -> Result<()> {
    let bytes = serde_json::to_vec(data)?;
    if bytes.len() as u64 > LIMIT {
        return Err("oversized cache row".into());
    }
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp)?;
    let result = file
        .write_all(&bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, path));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?)
}
fn fetch(query: Option<Value>) -> Result<Value> {
    let mut cmd = Command::new("/usr/bin/curl");
    let limit = if query.is_some() {
        LIMIT
    } else {
        8 * 1024 * 1024
    };
    cmd.env_clear().args([
        "-q",
        "--silent",
        "--fail",
        "--proto",
        "=https",
        "--max-time",
        "7",
        "--max-filesize",
        &limit.to_string(),
        "--write-out",
        "\n%{http_code}",
    ]);
    if let Some(q) = query {
        cmd.args([
            "--header",
            "Content-Type: application/json",
            "--data-binary",
            &q.to_string(),
            "https://api.osv.dev/v1/query",
        ]);
    } else {
        cmd.arg(
            "https://www.cisa.gov/sites/default/files/feeds/known_exploited_vulnerabilities.json",
        );
    }
    let output = crate::execute_with_limit(cmd, Duration::from_secs(9), limit as usize + 4)?;
    if output.code != 0 {
        return Err("service unavailable".into());
    }
    Ok(serde_json::from_slice(
        output
            .stdout
            .strip_suffix(b"\n200")
            .ok_or("incomplete response")?,
    )?)
}
fn parse_osv(
    data: &Value,
    id: &Regex,
    cve: &Regex,
) -> Result<(BTreeSet<String>, BTreeSet<String>)> {
    let mut names = BTreeSet::new();
    let mut aliases = BTreeSet::new();
    if data == &json!({}) {
        return Ok((names, aliases));
    }
    let list = data["vulns"].as_array().ok_or("invalid response")?;
    if list.is_empty() || data.as_object().is_none_or(|v| v.len() != 1) {
        return Err("incomplete response".into());
    }
    for item in list {
        let code = item["id"]
            .as_str()
            .filter(|s| id.is_match(s))
            .ok_or("invalid advisory")?;
        names.insert(code.to_string());
        if cve.is_match(code) {
            aliases.insert(code.to_string());
        }
        if let Some(values) = item.get("aliases") {
            for a in values.as_array().ok_or("bad aliases")? {
                let alias = a.as_str().ok_or("bad alias")?;
                if cve.is_match(alias) {
                    aliases.insert(alias.to_string());
                }
            }
        }
    }
    Ok((names, aliases))
}
fn kev(dir: &Path, aliases: &BTreeSet<String>, cve: &Regex, at: i64) -> Result<Vec<String>> {
    let path = dir.join("kev.json");
    let mut entry = load(&path)?;
    if !fresh(&entry, at) {
        let result = fetch(None)?;
        let list = result["vulnerabilities"].as_array().ok_or("invalid KEV")?;
        if list.is_empty() || result["count"].as_u64() != Some(list.len() as u64) {
            return Err("incomplete KEV".into());
        }
        entry = json!({"time":at,"ids":list.iter().map(|v|&v["cveID"]).collect::<Vec<_>>()});
        ids(&entry["ids"], cve)?;
        save(&path, &entry)?;
    }
    Ok(ids(&entry["ids"], cve)?
        .into_iter()
        .filter(|x| aliases.contains(x))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect())
}
fn public(s: &str) -> Result<Pin> {
    let pattern = Regex::new(&format!("^(npm|Go|PyPI):({NAME})@v?({VERSION})$"))?;
    let m = pattern
        .captures(s)
        .ok_or("expected ecosystem:name@version")?;
    if m[2].split('/').any(|x| matches!(x, "" | "." | "..")) {
        return Err("invalid package".into());
    }
    identity(&m[1], &m[2], &m[3])
}
pub fn run(home: &Path, args: &[&str]) -> Result<i32> {
    let (pins, gaps) = match args {
        [] => inventory(Path::new("."))?,
        ["--public", p] => (BTreeSet::from([public(p)?]), 0),
        [p] if p.starts_with("--public=") => (BTreeSet::from([public(&p[9..])?]), 0),
        _ => return Err("invalid audit options".into()),
    };
    if pins.is_empty() || pins.len() > 5000 {
        println!("Incomplete. No supported pins or too many entries.");
        return Ok(2);
    }
    let dir = home.join("advisories");
    fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)?;
    let meta = dir.symlink_metadata()?;
    if dir.canonicalize()? != dir
        || !meta.is_dir()
        || meta.uid() != uid()
        || meta.mode() & 0o077 != 0
    {
        return Err("unsafe cache".into());
    }
    let _lock = crate::history::lock(&dir, ".lock")?;
    let at = now()? as i64;
    let id = Regex::new(r"^[A-Za-z0-9][A-Za-z0-9._:-]{1,95}$")?;
    let cve = Regex::new(r"^CVE-\d{4}-\d{4,}$")?;
    let inventory = load(&dir.join("inventory.json"))?;
    let snapshot = if fresh(&inventory, at) {
        Some(inventory["pins"].as_object().ok_or("bad snapshot")?)
    } else {
        None
    };
    let (mut missing, mut flagged) = (0, 0);
    for (eco, name, v) in &pins {
        let key = digest(&[eco, name, v])?;
        let path = dir.join(format!("{key}.json"));
        let row = load(&path)?;
        let mut findings = snapshot
            .and_then(|s| s.get(&key))
            .map(|a| ids(a, &id))
            .transpose()?;
        let mut known = Vec::new();
        if !args.is_empty() {
            if row["ids"] == json!([]) {
                fs::remove_file(&path)?
            }
            let response = fetch(Some(
                json!({"package":{"name":name,"ecosystem":eco},"version":v}),
            ))?;
            let (matched, aliases) = parse_osv(&response, &id, &cve)?;
            let mut record = json!({"time":at,"ids":matched,"key":key,"sha256":"","kev":null});
            save(&path, &record)?;
            if !aliases.is_empty()
                && let Ok(links) = kev(&dir, &aliases, &cve, at)
            {
                known = links;
                record["kev"] = json!(known);
                save(&path, &record)?;
            }
            if !matched.is_empty() || findings.is_none() {
                findings = Some(matched.into_iter().collect())
            }
        } else if findings.as_ref().is_none_or(Vec::is_empty)
            && fresh(&row, at)
            && row["key"] == key
        {
            findings = Some(ids(&row["ids"], &id)?);
            if !row["kev"].is_null() {
                known = ids(&row["kev"], &cve)?
            }
        }
        let label = match findings {
            None => {
                missing += 1;
                "Unknown or stale. Refresh before use.".to_owned()
            }
            Some(names) if names.is_empty() => "No known OSV matches".into(),
            Some(names) => {
                flagged += 1;
                let label = if names.iter().any(|x| x.starts_with("MAL-")) {
                    "Malicious package report"
                } else {
                    "OSV advisory"
                };
                let extra = if known.is_empty() {
                    String::new()
                } else {
                    format!(
                        " (CISA known exploited: {})",
                        known[..known.len().min(4)].join(", ")
                    )
                };
                format!(
                    "{label}{extra} — {}",
                    names[..names.len().min(6)].join(", ")
                )
            }
        };
        if !args.is_empty() || label.contains('—') {
            println!("{eco} {name} {v} {label}")
        }
    }
    println!(
        "{} pins, {flagged} flagged, {missing} unknown/stale, {gaps} unresolved. Version check only.",
        pins.len()
    );
    Ok(if flagged > 0 {
        1
    } else if gaps + missing > 0 {
        2
    } else {
        0
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_public_only() {
        assert_eq!(
            public("PyPI:My__Lib@v1.3").unwrap(),
            ("PyPI".into(), "my-lib".into(), "1.3".into())
        );
        for invalid in [
            "npm:../test@1",
            "Go:pkg@latest",
            "PyPI:pkg@1 extra",
            "npm:foo//bar@1",
        ] {
            assert!(public(invalid).is_err())
        }
    }
    #[test]
    fn incomplete_is_not_clean() {
        let id = Regex::new("^[A-Z0-9-]+$").unwrap();
        let cve = Regex::new("^CVE-").unwrap();
        for data in [
            json!({"vulns":[]}),
            json!({"next_page_token":"x"}),
            json!({"vulns":[{}]}),
            json!(null),
        ] {
            assert!(parse_osv(&data, &id, &cve).is_err())
        }
        assert!(parse_osv(&json!({}), &id, &cve).unwrap().0.is_empty());
    }
}
