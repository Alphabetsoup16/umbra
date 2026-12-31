//! Account hooks and optional project coordination have separate consent.
use crate::{Result, store::uid};
use serde_json::{Value as V, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, IsTerminal, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

const BIN: &str = ".local/bin/umbra";
const LEDGER: &str = ".local/share/umbra/installation.json";
const AG: &str = ".gemini/config/plugins/umbra";
const SKILL: &str = include_str!("../integrations/skills/umbra/SKILL.md");
const LIMIT: u64 = 4 * 1024 * 1024;
#[derive(Clone, PartialEq)]
struct State {
    text: String,
    mode: u32,
}
type Image = Option<State>;
fn image(v: &V) -> Result<Image> {
    if v.is_null() {
        return Ok(None);
    }
    let text = v["text"]
        .as_str()
        .ok_or("Unsupported backup. Use the original installer.")?;
    let mode = v["mode"]
        .as_u64()
        .filter(|x| *x <= 0o777 && x & 0o022 == 0)
        .ok_or("Invalid backup mode")?;
    Ok(Some(State {
        text: text.into(),
        mode: mode as u32,
    }))
}
// Match the original Node installer's JSON property order, including Unicode.
fn hash(v: &Image) -> String {
    let s = match v {
        None => "null".into(),
        Some(s) => format!(r#"{{"text":{},"mode":{}}}"#, json!(s.text), s.mode),
    };
    format!("{:x}", Sha256::digest(s))
}
fn directory(home: &Path, path: &Path, create: bool) -> Result<bool> {
    let mut p = home.to_owned();
    for part in path.strip_prefix(home)?.components() {
        p.push(part);
        if create && !p.try_exists()? {
            fs::DirBuilder::new().mode(0o700).create(&p)?;
        }
        let m = match p.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
            m => m?,
        };
        if !m.is_dir() || m.uid() != uid() || m.mode() & 0o022 != 0 {
            return Err(format!("Unsafe directory {}", p.display()).into());
        }
    }
    Ok(true)
}
fn read(home: &Path, p: &Path) -> Result<Image> {
    if !directory(home, p.parent().ok_or("Invalid destination")?, false)? {
        return Ok(None);
    }
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(p)
    {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        f => f?,
    };
    let m = file.metadata()?;
    if !m.is_file()
        || m.nlink() != 1
        || m.uid() != uid()
        || m.mode() & 0o7022 != 0
        || m.len() > LIMIT
    {
        return Err(format!("Unsafe file {}", p.display()).into());
    }
    let mut text = String::new();
    file.take(LIMIT + 1).read_to_string(&mut text)?;
    if text.len() > LIMIT as usize {
        return Err("Settings too large".into());
    }
    Ok(Some(State {
        text,
        mode: m.mode() & 0o777,
    }))
}
// Only the Node launcher could have been a link in the old ledger.
// Never follow a link at a managed destination or recreate an arbitrary link.
fn legacy_entry(home: &Path, target: &Path) -> Result<bool> {
    if !target.starts_with(home)
        || !target.ends_with("bin/umbra.mjs")
        || target
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
        || target
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err("Invalid legacy launcher path".into());
    }
    match read(home, target)? {
        Some(f)
            if f.mode & 0o100 != 0
                && format!("{:x}", Sha256::digest(f.text.as_bytes()))
                    == "0786fc7d9a928799249c07662c686a728d1e7914fb6adbd4931482274746be9b" =>
        {
            Ok(true)
        }
        None => {
            // A migrated checkout no longer ships the target. Never manufacture a
            // broken executable link or change the original rollback record.
            let root = target
                .parent()
                .and_then(Path::parent)
                .ok_or("Missing legacy checkout")?;
            if read(home, &root.join("Cargo.toml"))?
                .is_some_and(|m| m.text.starts_with("[package]\nname = \"umbra-native\"\n"))
                && (read(home, &root.join("src/setup.rs"))?.is_some()
                    || read(home, &root.join("native/setup.rs"))?.is_some())
                && read(home, &root.join("src/cli.mjs"))?.is_none()
            {
                Ok(false)
            } else {
                Err("Review the missing legacy checkout before removal.".into())
            }
        }
        _ => Err(
            "Review the legacy Umbra launcher in its original checkout before restoring it.".into(),
        ),
    }
}
struct Change {
    restore_link: Option<PathBuf>,
    path: PathBuf,
    before: Image,
    after: Image,
}
impl Change {
    fn write(&self, home: &Path, undo: bool) -> Result<()> {
        let (old, new) = if undo {
            (&self.after, &self.before)
        } else {
            (&self.before, &self.after)
        };
        let p = &self.path;
        let check = || -> Result<()> {
            if undo && let Some(target) = &self.restore_link {
                if fs::read_link(p)? != *target {
                    return Err("Restored link changed".into());
                }
            } else if &read(home, p)? != old {
                return Err(format!("File changed {}", p.display()).into());
            }
            Ok(())
        };
        check()?;
        if !undo && let Some(target) = &self.restore_link {
            if !legacy_entry(home, target)? {
                return Err("Legacy launcher disappeared".into());
            }
            let tmp = p.with_file_name(format!(".umbra-{}.tmp", std::process::id()));
            std::os::unix::fs::symlink(target, &tmp)?;
            let result = check().and_then(|_| Ok(fs::rename(&tmp, p)?));
            if result.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            return result;
        }
        if let Some(s) = new {
            let dir = p.parent().ok_or("No parent")?;
            directory(home, dir, true)?;
            let tmp = dir.join(format!(".umbra-{}.tmp", std::process::id()));
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            let r = (|| -> Result<()> {
                f.write_all(s.text.as_bytes())?;
                f.set_permissions(fs::Permissions::from_mode(s.mode))?;
                f.sync_all()?;
                check()?;
                fs::rename(&tmp, p)?;
                Ok(())
            })();
            if r.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            r?;
        } else {
            fs::remove_file(p)?
        }
        Ok(())
    }
}
pub(crate) fn quote(s: &str) -> String {
    if s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_./-".contains(&b))
    {
        s.to_owned()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}
pub(crate) fn matching_hooks<'a>(groups: &'a [V], command: &'a str) -> impl Iterator<Item = &'a V> {
    groups.iter().filter(move |group| {
        group["command"] == command
            || group["hooks"]
                .as_array()
                .is_some_and(|hooks| hooks.iter().any(|h| h["command"] == command))
    })
}

fn merge(text: &str, template: &str, key: &str, bin: &str) -> Result<String> {
    let mut config: V = serde_json::from_str(text)?;
    let obj = config.as_object_mut().ok_or("Expected settings object")?;
    let hooks = obj
        .entry(key)
        .or_insert(json!({}))
        .as_object_mut()
        .ok_or("Invalid hooks")?;
    let mut groups: V = serde_json::from_str(template)?;
    let mut changed = false;
    for (event, items) in groups[key].as_object_mut().ok_or("Invalid template")? {
        let existing = hooks
            .entry(event)
            .or_insert(json!([]))
            .as_array_mut()
            .ok_or("Invalid hook list")?;
        for item in items.as_array_mut().ok_or("Invalid template")? {
            let hook = if item["hooks"].is_array() {
                &mut item["hooks"][0]
            } else {
                &mut *item
            };
            let cmd = hook["command"]
                .as_str()
                .ok_or("Invalid command")?
                .replace("{{UMBRA_BIN}}", bin);
            hook["command"] = json!(cmd);
            let mut matches = matching_hooks(existing, &cmd);
            if let Some(found) = matches.next() {
                if matches.next().is_some() {
                    return Err(format!("Review duplicate Umbra hooks for {event}").into());
                }
                if found != item {
                    return Err(format!("Review conflicting Umbra hook for {event}").into());
                }
                continue;
            }
            drop(matches);
            existing.push(item.clone());
            changed = true
        }
    }
    Ok(if changed {
        serde_json::to_string_pretty(&config)? + "\n"
    } else {
        text.to_owned()
    })
}

// Only subtract exact groups that the receipt proves we added. Never
// claim restored dotfiles or silently drop another tool's configuration.
fn references(value: &V, bin: &str) -> bool {
    match value {
        V::Array(a) => a.iter().any(|v| references(v, bin)),
        V::Object(o) => o.iter().any(|(k, v)| {
            k == "command"
                && v.as_str()
                    .is_some_and(|c| c.contains(bin) || c.contains(".local/bin/umbra hook "))
                || references(v, bin)
        }),
        _ => false,
    }
}

fn disconnect_image(
    current: &Image,
    receipt: Option<&V>,
    template: &str,
    key: &str,
    bin: &str,
) -> Result<Image> {
    let Some(file) = current else {
        if receipt.is_some() {
            return Err("Missing settings".into());
        }
        return Ok(None);
    };
    let Some(r) = receipt else {
        if references(&serde_json::from_str(&file.text)?, bin) {
            return Err("Unowned launcher reference".into());
        }
        return Ok(None);
    };
    let original = image(&r["before"])?;
    let text = original.as_ref().map_or("{}", |v| v.text.as_str());
    let prior: V = serde_json::from_str(text)?;
    if references(&prior, bin) {
        return Err("Original settings reference the launcher".into());
    }
    if hash(current) == r["hash"] {
        return Ok(original);
    }
    let mut config: V = serde_json::from_str(&file.text)?;
    let expected = State {
        text: merge(text, template, key, bin)?,
        mode: original.as_ref().map_or(0o600, |v| v.mode),
    };
    if hash(&Some(expected)) != r["hash"] {
        return Err("Cannot verify installed groups".into());
    }
    let groups: V = serde_json::from_str(&merge("{}", template, key, bin)?)?;
    let hooks = config
        .get_mut(key)
        .and_then(V::as_object_mut)
        .ok_or("Missing hooks")?;
    for (event, items) in groups[key].as_object().ok_or("Invalid template")? {
        let list = hooks
            .get_mut(event)
            .and_then(V::as_array_mut)
            .ok_or("Missing event")?;
        for item in items.as_array().ok_or("Invalid group")? {
            let index = list.iter().position(|v| v == item).ok_or("Changed group")?;
            list.remove(index);
        }
        if list.is_empty() && prior[key].get(event).is_none() {
            hooks.remove(event);
        }
    }
    if hooks.is_empty() && prior.get(key).is_none() {
        config.as_object_mut().unwrap().remove(key);
    }
    if references(&config, bin) {
        return Err("Extra launcher reference".into());
    }
    if config == prior && original.as_ref().is_none_or(|v| v.mode == file.mode) {
        return Ok(original);
    }
    Ok(Some(State {
        text: serde_json::to_string_pretty(&config)? + "\n",
        mode: file.mode,
    }))
}

use providers::{FormerClient, Targets, Template, previous_client, targets};

// Discovery produces a plan. Only the transaction below can write it.
pub(crate) fn validate_home(home: &Path) -> Result<()> {
    if home.canonicalize()? != home
        || home.metadata()?.uid() != uid()
        || home.metadata()?.mode() & 0o022 != 0
        || home
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err("Use a private, absolute home directory".into());
    }
    Ok(())
}

pub(crate) fn installation(home: &Path, remove: bool) -> Result<PathBuf> {
    let exe = std::env::current_exe()?.canonicalize()?;
    let local = home.join(".local/lib/umbra/umbra-native");
    let wheel = home.join(".local/share/umbra-cli/bin/umbra");
    let brew = Path::new("/opt/homebrew/opt/umbra/bin/umbra");
    let stable = if brew.canonicalize().ok().as_ref() == Some(&exe) {
        brew
    } else if exe == wheel && directory(home, wheel.parent().unwrap(), false)? {
        &wheel
    } else {
        if !remove && (exe != local || !directory(home, local.parent().unwrap(), false)?) {
            return Err("Install the executable in ~/.local/lib/umbra/umbra-native or use the reviewed Homebrew formula or the dedicated PyPI path ~/.local/share/umbra-cli/bin/umbra first.".into());
        }
        &local
    };
    let meta = exe.metadata()?;
    if !remove && (meta.uid() != uid() || meta.mode() & 0o122 != 0o100) {
        return Err("Unsafe executable ownership or permissions".into());
    }
    Ok(stable.to_owned())
}

mod providers {
    use super::*;
    pub(super) enum Template {
        Hooks(&'static str, &'static str),
        Text(String),
    }
    pub(super) struct Targets {
        pub(super) clients: Vec<&'static str>,
        pub(super) active: Vec<(PathBuf, Template)>,
        pub(super) absent: std::collections::BTreeSet<PathBuf>,
    }
    fn client_path(home: &Path, path: &Path) -> bool {
        path != home
            && path.starts_with(home)
            && !path
                .components()
                .any(|p| p == std::path::Component::ParentDir)
            && path
                .to_str()
                .is_some_and(|p| !p.chars().any(char::is_control))
    }

    #[test]
    fn provider_paths_stay_inside_home() {
        let home = Path::new("/sandbox/test");
        assert!(client_path(home, &home.join("custom profile/hooks.json")));
        for path in [
            "/sandbox/test",
            "/sandbox/test2/config",
            "/sandbox/test/../outside",
            "/sandbox/test/a\nb",
            "relative",
        ] {
            assert!(!client_path(home, Path::new(path)));
        }
    }

    fn client_home(home: &Path, var: &str, default: &str) -> Result<PathBuf> {
        let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
            return Ok(home.join(default));
        };
        let path = PathBuf::from(value);
        if !client_path(home, &path) {
            return Err(
                format!("Review {var}. Use an absolute client directory under your home.").into(),
            );
        }
        Ok(path)
    }

    // Classify only former client files. A receipt never authorizes an old path for writes.
    pub(super) enum FormerClient {
        Missing,
        Unresolved,
    }
    pub(super) fn previous_client(home: &Path, path: &Path) -> Result<Option<FormerClient>> {
        if !client_path(home, path) {
            return Ok(None);
        }
        if ["hooks.json", "settings.json", "skills/umbra/SKILL.md"]
            .iter()
            .any(|suffix| path.ends_with(suffix))
        {
            return Ok(Some(FormerClient::Unresolved));
        }
        if !["__init__.py", "lessons.py", "plugin.yaml"]
            .iter()
            .any(|name| path.ends_with(Path::new("plugins/hermes-umbra").join(name)))
        {
            return Ok(None);
        }
        let Some(profile) = path.ancestors().nth(3) else {
            return Ok(None);
        };
        let root = client_home(home, "HERMES_HOME", ".hermes")?;
        let known = profile == root
            || (profile.parent() == Some(root.join("profiles").as_path())
                && profile
                    .file_name()
                    .is_some_and(|n| !n.to_string_lossy().starts_with('.')));
        Ok(Some(if known && !directory(home, profile, false)? {
            FormerClient::Missing
        } else {
            FormerClient::Unresolved
        }))
    }

    fn hermes(home: &Path, remove: bool, out: &mut Vec<(PathBuf, Template)>) -> Result<()> {
        let root = client_home(home, "HERMES_HOME", ".hermes")?;
        if !directory(home, &root, false)? {
            return Ok(());
        }
        let mut profiles = vec![root.clone()];
        let dir = root.join("profiles");
        if directory(home, &dir, false)? {
            for item in fs::read_dir(dir)?.take(64) {
                let item = item?;
                if item.file_type()?.is_dir()
                    && item.file_name().to_str().is_some_and(|name| {
                        !name.starts_with('.') && !name.chars().any(char::is_control)
                    })
                {
                    profiles.push(item.path());
                }
            }
        }
        profiles.sort();
        for profile in profiles {
            if !directory(home, &profile, false)? {
                continue;
            }
            if directory(home, &profile.join("plugins/workspace-evidence"), false)? {
                println!(
                    "Hermes {} · existing host integration, skipping standalone hooks",
                    profile.display()
                );
                continue;
            }
            let dest = profile.join("plugins/hermes-umbra");
            let config = profile.join("umbra.json");
            if !remove {
                let Some(settings) = read(home, &config)? else {
                    println!(
                        "Hermes {} · add a private umbra.json with approved repositories to connect",
                        profile.display()
                    );
                    continue;
                };
                if settings.mode != 0o600 || settings.text.len() > 16384 {
                    return Err(format!(
                        "Review private Hermes repository aliases in {}",
                        config.display()
                    )
                    .into());
                }
                let aliases: V = serde_json::from_str(&settings.text)?;
                let r = aliases["repositories"]
                    .as_object()
                    .ok_or("Expected Hermes repositories")?;
                if r.is_empty()
                    || r.iter().any(|(alias, v)| {
                        alias.is_empty()
                            || alias.len() > 64
                            || !alias
                                .bytes()
                                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                            || alias.starts_with(['.', '-'])
                            || !v.as_str().is_some_and(|s| Path::new(s).is_absolute())
                    })
                {
                    return Err(format!(
                        "Review private Hermes repository aliases in {}",
                        config.display()
                    )
                    .into());
                }
                for (name, value) in r {
                    let root = Path::new(value.as_str().unwrap());
                    let git = root.join(".git");
                    if root.canonicalize().as_deref().ok() != Some(root)
                        || !git.exists()
                        || git.is_symlink()
                    {
                        println!(
                            "Hermes · unavailable checkout for alias {name} · check umbra.json"
                        );
                    }
                }
                println!(
                    "Detected Hermes {} · enable hermes-umbra in this profile after setup",
                    profile.display()
                );
            }
            for (name, text) in [
                (
                    "__init__.py",
                    include_str!("../integrations/hermes/hermes-umbra/__init__.py"),
                ),
                (
                    "lessons.py",
                    include_str!("../integrations/hermes/hermes-umbra/lessons.py"),
                ),
                (
                    "plugin.yaml",
                    include_str!("../integrations/hermes/hermes-umbra/plugin.yaml"),
                ),
            ] {
                out.push((dest.join(name), Template::Text(text.into())));
            }
        }
        Ok(())
    }

    fn launcher(home: &Path, remove: bool) -> Result<Template> {
        let stable = installation(home, remove)?;
        Ok(Template::Text(format!(
            "#!/bin/sh\n# Umbra local launcher\n# Umbra native v1\nexec {} \"$@\"\n",
            quote(stable.to_str().ok_or("Executable path")?)
        )))
    }

    pub(super) fn targets(home: &Path, remove: bool) -> Result<Targets> {
        let mut clients = Vec::new();
        let mut absent = std::collections::BTreeSet::new();
        let mut out = vec![(home.join(BIN), launcher(home, remove)?)];
        for (host, base, settings, template) in [
            (
                "codex",
                ".codex",
                "hooks.json",
                include_str!("../integrations/codex/hooks.json"),
            ),
            (
                "antigravity",
                ".gemini/config",
                "hooks.json",
                include_str!("../integrations/antigravity/hooks.json"),
            ),
            (
                "claude",
                ".claude",
                "settings.json",
                include_str!("../integrations/claude/hooks.json"),
            ),
        ] {
            let config = match host {
                "codex" => client_home(home, "CODEX_HOME", base)?,
                "claude" => client_home(home, "CLAUDE_CONFIG_DIR", base)?,
                _ => home.join(base),
            };
            let present = directory(home, &config, false)?;
            let start = out.len();
            if present && !remove {
                clients.push(host);
                println!("Detected {host} {}", config.display())
            }
            let ag = host == "antigravity";
            let dir = if ag { home.join(AG) } else { config };
            out.push((
                dir.join(settings),
                Template::Hooks(template, if ag { "umbra" } else { "hooks" }),
            ));
            if host != "claude" {
                out.push((
                    dir.join("skills/umbra/SKILL.md"),
                    Template::Text(SKILL.replace("{{HOST}}", host)),
                ))
            }
            if ag {
                out.push((
                    dir.join("README.md"),
                    Template::Text(include_str!("../integrations/antigravity/README.md").into()),
                ));
                out.push((
                    dir.join("plugin.json"),
                    Template::Text(include_str!("../integrations/antigravity/plugin.json").into()),
                ));
            }
            if !present {
                absent.extend(out.drain(start..).map(|(path, _)| path));
            }
        }
        let before_hermes = out.len();
        hermes(home, remove, &mut out)?;
        if !remove && before_hermes < out.len() {
            clients.push("hermes");
        }
        let mut unique = std::collections::BTreeSet::new();
        if out.iter().any(|(p, _)| !unique.insert(p)) {
            return Err("Overlapping client configuration paths".into());
        }
        Ok(Targets {
            active: out,
            absent,
            clients,
        })
    }
}

fn interactive() -> bool {
    std::io::stdin().is_terminal() && std::io::stdout().is_terminal()
}
fn confirm(question: &str) -> Result<bool> {
    print!("{question} [y/N] ");
    std::io::stdout().flush()?;
    let mut answer = String::new();
    std::io::stdin().read_line(&mut answer)?;
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "yes" | "y"
    ))
}

struct Project {
    root: PathBuf,
    id: String,
    git: (u64, u64),
    activity: Option<String>,
}

fn identity(root: &Path) -> Result<(u64, u64)> {
    let m = root.join(".git").symlink_metadata()?;
    Ok((m.dev(), m.ino()))
}

// History provides paths, never consent. Bound both SQLite work and filesystem probes.
fn recent_projects(
    home: &Path,
    store: &Path,
    live: &rusqlite::Connection,
    choices: &mut Vec<Project>,
) -> Result<()> {
    let Some(history) = crate::store::read_only(store, "history")? else {
        return Ok(());
    };
    let now = crate::store::now()?;
    let window = [now - 7. * 86400., now];
    let mut paths = history.prepare("
        WITH recent AS (
          SELECT * FROM (SELECT repo_root,harness,created_at FROM edit_provenance ORDER BY id DESC LIMIT 2048)
          UNION ALL
          SELECT * FROM (SELECT repo_root,harness,created_at FROM turn_checkpoints ORDER BY id DESC LIMIT 256)
        )
        SELECT repo_root,harness FROM recent WHERE harness IN ('codex','antigravity')
        AND length(repo_root) BETWEEN 1 AND 1024 AND unixepoch(created_at) BETWEEN ? AND ?
        GROUP BY repo_root,harness ORDER BY max(created_at) DESC,repo_root,harness LIMIT 32")?;
    let mut active = live.prepare(
        "SELECT 1 FROM sessions WHERE project=? AND host=? AND seen BETWEEN ? AND ?
        AND NOT EXISTS (SELECT 1 FROM config WHERE project=sessions.project)",
    )?;
    let mut rows = paths.query(window)?;
    while let Some(row) = rows.next()? {
        let path: String = row.get(0)?;
        let host: String = row.get(1)?;
        let root = PathBuf::from(&path);
        if path.chars().any(char::is_control)
            || root == home
            || !root.starts_with(home)
            || root.components().any(|p| {
                matches!(
                    p,
                    std::path::Component::ParentDir | std::path::Component::CurDir
                )
            })
            || crate::predict::excluded(store, home, "auto", &root)
        {
            continue;
        }
        let git = root.join(".git");
        let id = crate::store::digest(&[git.to_str().ok_or("Invalid root")?])?;
        if !active.exists(rusqlite::params![id, host, window[0], now])? {
            continue;
        }
        if !directory(home, &git, false).unwrap_or(false)
            || git.join("commondir").try_exists().unwrap_or(true)
            || !git
                .join("HEAD")
                .symlink_metadata()
                .is_ok_and(|m| m.is_file())
        {
            continue;
        }
        if let Some(existing) = choices.iter_mut().find(|p| p.id == id) {
            if let Some(label) = &mut existing.activity {
                label.push_str(&format!(" + {host}"));
            }
        } else if choices.len() < 8
            && let Ok(git) = identity(&root)
        {
            choices.push(Project {
                root,
                id,
                git,
                activity: Some(host),
            });
        }
    }
    Ok(())
}

fn projects(home: &Path, store: &Path, explicit: bool) -> Result<Vec<Project>> {
    use crate::store::{Scope, mode, read_only};
    let live = read_only(store, "live")?;
    let mut choices = Vec::new();
    match Scope::at(Path::new(".")) {
        Ok(scope) => {
            let root = scope.root;
            let id = scope.project;
            let current = match &live {
                Some(db) => mode(db, &id)?,
                None => "advisory".into(),
            };
            match current.as_str() {
                "managed" => {
                    println!("Already managed · {root:?} · keeping existing test approvals")
                }
                "advisory" => choices.push(Project {
                    git: identity(&root)?,
                    root,
                    id,
                    activity: None,
                }),
                _ if explicit => {
                    return Err("Project disabled. Review umbra mode before connecting.".into());
                }
                _ => println!("Project disabled · keeping coordination off"),
            }
        }
        Err(e) if explicit => return Err(e),
        Err(_) => {
            println!("To include another project, run setup inside its Git checkout with a commit.")
        }
    }
    // Never leak unrelated checkout names to redirected output or automation.
    if !explicit
        && interactive()
        && let Some(db) = live
        && recent_projects(home, store, &db, &mut choices).is_err()
    {
        eprintln!("Recent project list incomplete. Run setup inside any missing checkout.");
    }
    Ok(choices)
}

fn review(choices: &[Project], account: bool) -> Result<Option<Vec<&Project>>> {
    if account {
        println!(
            "Your selection also applies all listed account-wide changes. Type hooks for those changes alone."
        );
    }
    print!("Enter project numbers separated by commas or type all [Enter cancels] ");
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    match line.trim() {
        "" => Ok(None),
        "hooks" if account => Ok(Some(vec![])),
        "all" => Ok(Some(choices.iter().collect())),
        numbers => {
            let mut selected: Vec<&Project> = Vec::new();
            for part in numbers.split(',') {
                let Some(i) = part
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=choices.len()).contains(n))
                else {
                    return Err("Invalid selection. No client or project changes.".into());
                };
                let p = &choices[i - 1];
                if !selected.iter().any(|q| q.id == p.id) {
                    selected.push(p);
                }
            }
            Ok(Some(selected))
        }
    }
}

pub fn run(home: &Path, store: &Path, args: &[&str]) -> Result<i32> {
    let explicit = args.contains(&"--managed");
    let (remove, apply, doctor) = match args {
        ["setup"] => (false, interactive(), false),
        ["setup", "--check" | "--managed"] => (false, false, false),
        ["setup", "--apply"]
        | ["setup", "--managed", "--apply"]
        | ["setup", "--apply", "--managed"] => (false, true, false),
        ["setup", "--remove"] => (true, false, false),
        ["setup", "--remove", "--apply"] => (true, true, false),
        ["doctor", "--setup"] => (false, false, true),
        _ => return Err("See umbra setup --help".into()),
    };
    validate_home(home)?;
    // Explicit project selection must fail before creating even the lock directory.
    let choices = if remove || doctor {
        vec![]
    } else {
        projects(home, store, explicit)?
    };
    let ledger = home.join(LEDGER);
    let dir = ledger.parent().unwrap();
    let _lock = if apply {
        directory(home, dir, true)?;
        Some(crate::history::lock(dir, "installation.lock")?)
    } else {
        None
    };
    let previous = read(home, &ledger)?;
    let prior_records: Vec<V> = if let Some(s) = &previous {
        if s.mode != 0o600 {
            return Err("Installation record must be private".into());
        }
        serde_json::from_str(&s.text)?
    } else {
        Vec::new()
    };
    let Targets {
        active: mut targets,
        absent,
        clients,
    } = targets(home, remove)?;
    let bin = home.join(BIN);
    let quoted = quote(bin.to_str().ok_or("Unknown launcher")?);
    let mut verified = std::collections::BTreeMap::new();
    let mut blocked = std::collections::BTreeSet::new();
    for (path, template) in &targets {
        let Template::Hooks(t, key) = template else {
            continue;
        };
        let receipt = prior_records
            .iter()
            .find(|r| r["file"].as_str() == path.to_str());
        let current = read(home, path)?;
        match disconnect_image(&current, receipt, t, key, &quoted) {
            Ok(after) => {
                verified.insert(path.clone(), (current, after));
            }
            Err(e) => {
                let issue = if receipt.is_some() {
                    "Changed since installation"
                } else {
                    "Unverified settings"
                };
                eprintln!(
                    "{issue} {} · {e}. Review the client's Umbra callbacks and original installation record before uninstalling.",
                    path.display()
                );
                if !remove {
                    return Ok(1);
                }
                blocked.insert(path.parent().ok_or("Missing parent")?.to_owned());
            }
        }
    }
    let installed = !prior_records.is_empty();
    let mut records = Vec::with_capacity(prior_records.len());
    let mut missing = Vec::new();
    let mut unresolved = Vec::new();
    let mut legacy = None;
    let mut retired = false;
    let mut seen = std::collections::BTreeSet::new();
    for r in prior_records {
        let path = Path::new(r["file"].as_str().ok_or("Invalid installation record")?);
        let unexpected = "Unexpected installation entry. Review settings before continuing.";
        if !seen.insert(path.to_owned()) {
            return Err(unexpected.into());
        }
        if !absent.contains(path) && !targets.iter().any(|(p, _)| p == path) {
            image(&r["before"])?;
            match previous_client(home, path)?.ok_or(unexpected)? {
                FormerClient::Missing => missing.push(r),
                FormerClient::Unresolved => unresolved.push(r),
            }
            continue;
        }
        if let Some(link) = r["before"].get("link") {
            if path != home.join(BIN) || r["before"] != json!({"link":link}) {
                return Err("Unexpected link in installation record".into());
            }
            let target = PathBuf::from(link.as_str().ok_or("Invalid legacy link")?);
            if legacy_entry(home, &target)? {
                legacy = Some(target);
            } else {
                retired = true;
                if remove {
                    println!("Retired Node launcher. No obsolete link will be restored.");
                }
            }
        } else {
            image(&r["before"])?;
        }
        if absent.contains(path) {
            missing.push(r);
            continue;
        }
        if blocked.iter().any(|dir| path.starts_with(dir)) {
            unresolved.push(r);
            continue;
        }
        if !verified.contains_key(path) && r["hash"] != hash(&read(home, path)?) {
            return Err(format!("Changed since installation {}", path.display()).into());
        }
        records.push(r);
    }
    let partial = !unresolved.is_empty() || !blocked.is_empty();
    if partial && blocked.is_empty() {
        eprintln!(
            "Unresolved client settings. Restore the original CODEX_HOME, CLAUDE_CONFIG_DIR or HERMES_HOME and Hermes profile configuration, then repeat setup --remove --apply. Other verified clients can be disconnected separately."
        );
        if !remove {
            return Ok(1);
        }
    }
    let stale = !missing.is_empty();
    let mut changes = vec![];
    if stale {
        println!("Retire {} entries for missing clients", missing.len());
        // Keep only displaced settings. Never recreate the deleted client.
        missing.retain(|r| !r["before"].is_null());
        if !missing.is_empty() {
            let backup = Some(State {
                text: serde_json::to_string(&missing)?,
                mode: 0o600,
            });
            let path = dir.join(format!("removed-{}.json", hash(&backup)));
            println!("Preserve original settings at {}", path.display());
            match read(home, &path)? {
                None => changes.push(Change {
                    path,
                    before: None,
                    after: backup,
                    restore_link: None,
                }),
                prior if prior == backup => (),
                _ => return Err("Review conflicting settings backup".into()),
            }
        }
    }
    if !remove && targets.len() > 1 {
        println!(
            "Account-wide hooks can retain prompt excerpts, paths and untracked files in Git snapshots. New projects start advisory. Use umbra predict --shadow for silent collection."
        )
    }
    // Connect the launcher first, disconnect it last. Even during rollback
    // no installed client should point at a launcher we have just removed.
    if remove {
        targets.reverse();
    }
    for (path, template) in targets {
        let saved = records
            .iter_mut()
            .find(|r| r["file"].as_str() == path.to_str());
        if partial && path == bin {
            if let Some(r) = saved {
                unresolved.push(r.clone());
            }
            continue;
        }
        if remove && saved.is_none() {
            continue;
        }
        let (before, restore) = match verified.remove(&path) {
            Some(pair) => pair,
            None => (read(home, &path)?, None),
        };
        let restore_link = if remove && path == bin {
            legacy.take()
        } else {
            None
        };
        let after = if restore_link.is_some() || (remove && retired && path == bin) {
            None
        } else if remove {
            if matches!(template, Template::Hooks(..)) {
                restore
            } else {
                image(&saved.unwrap()["before"])?
            }
        } else {
            let text = match template {
                Template::Hooks(template, key) => merge(
                    before.as_ref().map_or("{}", |s| s.text.as_str()),
                    template,
                    key,
                    &quoted,
                )?,
                Template::Text(s) => {
                    if saved.is_none() && before.as_ref().is_some_and(|old| old.text != s) {
                        return Err(format!("Unmanaged destination {}", path.display()).into());
                    }
                    s
                }
            };
            let result = Some(State {
                text,
                mode: if path == bin {
                    0o755
                } else {
                    before.as_ref().map_or(0o600, |s| s.mode)
                },
            });
            if result == before {
                continue;
            }
            let digest = hash(&result);
            if let Some(r) = saved {
                r["hash"] = json!(digest)
            } else {
                records.push(json!({"file":path,"hash":digest,"before":before.as_ref().map(|s|json!({"text":s.text,"mode":s.mode}))}))
            }
            result
        };
        if let Some(target) = &restore_link {
            println!(
                "Restore launcher link {} → {}",
                path.display(),
                target.display()
            );
        } else {
            println!(
                "{} {}",
                if after.is_some() { "Write" } else { "Remove" },
                path.display()
            );
        }
        changes.push(Change {
            restore_link,
            path,
            before,
            after,
        });
    }
    if doctor && clients.is_empty() {
        println!("No client configured · launcher check only");
    }
    let account = !remove && (!changes.is_empty() || stale);
    if !choices.is_empty() {
        println!("Optional managed mode · includes linked worktrees
Enables claim checks and qualified hints under your Predict settings. Switching clears test approvals. No source sharing or test permissions are granted.");
        for (i, p) in choices.iter().enumerate() {
            println!(
                "  {}. {:?} · {}",
                i + 1,
                p.root,
                p.activity.as_deref().unwrap_or("current")
            );
        }
        if !explicit && (!apply || !interactive()) {
            println!(
                "Choose projects in a terminal with umbra setup. Scripts can use --managed --apply for the current project only."
            );
        }
    }
    let selection = if !apply {
        Some(vec![])
    } else if interactive() && !explicit && !choices.is_empty() {
        review(&choices, account)?
    } else if interactive() && account && !confirm("Apply the listed account-wide changes?")? {
        None
    } else if explicit {
        Some(choices.iter().collect())
    } else {
        Some(vec![])
    };
    let Some(selected) = selection else {
        println!("Cancelled. No client or project changes.");
        return Ok(0);
    };
    let enable = || -> Result<()> {
        if selected.is_empty() {
            return Ok(());
        }
        let mut ids = Vec::new();
        for p in &selected {
            let recent = p.activity.is_some();
            if recent && !directory(home, &p.root.join(".git"), false)? {
                return Err("Project unavailable. Review setup again.".into());
            }
            let scope = crate::store::Scope::at(&p.root)?;
            if scope.root != p.root || scope.project != p.id || identity(&p.root)? != p.git {
                return Err("Project changed. Review setup again.".into());
            }
            ids.push((p.id.as_str(), recent));
        }
        crate::predict::manage_reviewed(store, &ids)?;
        println!(
            "Managed projects enabled · {}. Check hint progress with umbra status.",
            ids.len()
        );
        Ok(())
    };
    let guide = || {
        if remove {
            return;
        }
        if clients.is_empty() {
            println!(
                "No supported hooks selected · open a client once, then rerun umbra setup. Local navigation works now."
            );
            return;
        }
        for client in &clients {
            let step = match *client {
                "codex" => "review /hooks and trust the Umbra commands",
                "antigravity" => "enable the Umbra plugin",
                "hermes" => "enable hermes-umbra and use an approved repository alias",
                _ => "review hooks in a fresh session (experimental)",
            };
            println!("  {client} · {step}");
        }
        println!(
            "Verify delivery · start a new thread in a Git project, ask about a file, then run umbra status there."
        );
    };
    if changes.is_empty() && !stale {
        if partial {
            return Ok(1);
        }
        println!(
            "{}",
            if remove {
                "Nothing to remove"
            } else {
                "Already current · installed files match. Client delivery is checked separately with umbra status."
            }
        );
        enable()?;
        guide();
        return Ok(0);
    }
    if !apply {
        if remove {
            println!(
                "Preview only. Disconnect before uninstalling with umbra setup --remove --apply. History and grants remain."
            );
        } else {
            println!(
                "{} · run umbra setup in a terminal to review changes.",
                if installed {
                    "Upgrade or repair"
                } else {
                    "First setup"
                }
            );
            guide();
        }
        return Ok(if doctor || partial { 1 } else { 0 });
    }
    if partial {
        records = unresolved;
    }
    let after = if remove && !partial {
        None
    } else {
        let text = serde_json::to_string(&records)?;
        if text.len() > LIMIT as usize {
            return Err("Installation record too large".into());
        }
        Some(State { text, mode: 0o600 })
    };
    if changes.iter().any(|c| {
        c.after
            .as_ref()
            .is_some_and(|s| s.text.len() > LIMIT as usize)
    }) {
        return Err("Settings too large".into());
    }
    changes.push(Change {
        restore_link: None,
        path: ledger,
        before: previous,
        after,
    });
    // The project transaction is the final step. Revert hook writes if it fails.
    for (i, step) in changes
        .iter()
        .map(|c| c.write(home, false))
        .chain(std::iter::once_with(enable))
        .enumerate()
    {
        if let Err(err) = step {
            for prior in changes[..i].iter().rev() {
                if prior.write(home, true).is_err() {
                    eprintln!("Review incomplete restore at {}", prior.path.display())
                }
            }
            return Err(err);
        }
    }
    if partial {
        eprintln!("Partial disconnect. Unresolved receipts and launcher retained.");
        return Ok(1);
    }
    println!("Done. History is unchanged. No test permissions were granted.");
    if remove {
        println!("Disconnected · uninstall using your original installer when ready.");
    }
    guide();
    Ok(0)
}
