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

enum Template {
    Hooks(&'static str, &'static str),
    Text(String),
}
struct Targets {
    clients: Vec<&'static str>,
    active: Vec<(PathBuf, Template)>,
    absent: std::collections::BTreeSet<PathBuf>,
}
fn client_home(home: &Path, var: &str, default: &str) -> Result<PathBuf> {
    let Some(value) = std::env::var_os(var).filter(|v| !v.is_empty()) else {
        return Ok(home.join(default));
    };
    let path = PathBuf::from(value);
    if !path.starts_with(home)
        || path == home
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
        || path
            .to_str()
            .is_none_or(|p| p.chars().any(char::is_control))
    {
        return Err(
            format!("Review {var}. Use an absolute client directory under your home.").into(),
        );
    }
    Ok(path)
}

// Classify only former client files. A receipt never authorizes an old path for writes.
enum FormerClient {
    Missing,
    Unresolved,
}
fn previous_client(home: &Path, path: &Path) -> Result<Option<FormerClient>> {
    if !path.starts_with(home)
        || path
            .components()
            .any(|p| p == std::path::Component::ParentDir)
        || path.to_string_lossy().chars().any(char::is_control)
    {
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
            if settings.mode != 0o600
                || settings.text.len() > 16384
                || serde_json::from_str::<V>(&settings.text)?["repositories"]
                    .as_object()
                    .is_none_or(|r| {
                        r.is_empty()
                            || r.iter().any(|(alias, v)| {
                                alias.is_empty()
                                    || alias.len() > 64
                                    || !alias
                                        .bytes()
                                        .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
                                    || alias.starts_with(['.', '-'])
                                    || !v.as_str().is_some_and(|s| Path::new(s).is_absolute())
                            })
                    })
            {
                return Err(format!(
                    "Review private Hermes repository aliases in {}",
                    config.display()
                )
                .into());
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

fn targets(home: &Path, remove: bool) -> Result<Targets> {
    let mut clients = Vec::new();
    let mut absent = std::collections::BTreeSet::new();
    let mut out = Vec::new();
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
            return Err("Install the executable in ~/.local/lib/umbra/umbra-native or use the reviewed Homebrew formula or dedicated PyPI environment first.".into());
        }
        &local
    };
    let meta = exe.metadata()?;
    if !remove && (meta.uid() != uid() || meta.mode() & 0o122 != 0o100) {
        return Err("Unsafe executable ownership or permissions".into());
    }
    out.push((
        home.join(BIN),
        Template::Text(format!(
            "#!/bin/sh\n# Umbra local launcher\n# Umbra native v1\nexec {} \"$@\"\n",
            quote(stable.to_str().ok_or("Executable path")?)
        )),
    ));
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

fn project_choice(store: &Path, explicit: bool, apply: bool) -> Result<Option<String>> {
    use crate::store::{Scope, mode, read_only};
    let project = match Scope::at(Path::new(".")) {
        Ok(scope) => scope,
        Err(e) if explicit => return Err(e),
        Err(_) => {
            println!(
                "For project hints, run umbra setup --apply inside a Git checkout with a commit."
            );
            return Ok(None);
        }
    };
    let current = match read_only(store, "live")? {
        Some(db) => mode(&db, &project.project)?,
        None => "advisory".into(),
    };
    let root = project.root;
    match current.as_str() {
        "managed" => {
            println!("Already managed · {root:?} · keeping existing test approvals");
            return Ok(None);
        }
        "advisory" => (),
        _ if explicit => {
            return Err("Project disabled. Review umbra mode before connecting.".into());
        }
        _ => {
            println!("Project disabled · keeping coordination off");
            return Ok(None);
        }
    }
    println!("Optional managed mode · {root:?} and its linked worktrees
Enables claim checks and allows qualified hints under your Predict settings. Changing mode clears existing test approvals. No source sharing or test permissions are granted.");
    if !apply || !explicit && !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        println!("To include this project, use umbra setup --apply --managed.");
        return Ok(None);
    }
    if !explicit {
        print!("Enable managed mode for this project? [y/N] ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "yes" | "y") {
            println!("Project stays advisory.");
            return Ok(None);
        }
    }
    Ok(Some(project.project))
}

pub fn run(home: &Path, store: &Path, args: &[&str]) -> Result<i32> {
    let explicit = args.contains(&"--managed");
    let (remove, apply, doctor) = match args {
        ["setup"] | ["setup", "--managed"] => (false, false, false),
        ["setup", "--apply"]
        | ["setup", "--managed", "--apply"]
        | ["setup", "--apply", "--managed"] => (false, true, false),
        ["setup", "--remove"] => (true, false, false),
        ["setup", "--remove", "--apply"] => (true, true, false),
        ["doctor", "--setup"] => (false, false, true),
        _ => return Err("See umbra setup --help".into()),
    };
    if home.canonicalize()? != home
        || home.metadata()?.uid() != uid()
        || home.metadata()?.mode() & 0o022 != 0
        || home
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
    {
        return Err("Use a private, absolute home directory".into());
    }
    let project = if remove || doctor {
        None
    } else {
        project_choice(store, explicit, apply)?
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
        active: targets,
        absent,
        clients,
    } = targets(home, remove)?;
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
        if r["hash"] != hash(&read(home, path)?) {
            return Err(format!("Changed since installation {}", path.display()).into());
        }
        records.push(r);
    }
    let partial = !unresolved.is_empty();
    if partial {
        eprintln!(
            "Unresolved client settings. Restore the original CODEX_HOME, CLAUDE_CONFIG_DIR or HERMES_HOME and Hermes profile configuration, then repeat setup --remove --apply. Other verified clients can be disconnected separately."
        );
        if !remove {
            return Ok(1);
        }
    }
    let stale = !missing.is_empty();
    let bin = home.join(BIN);
    let quoted = quote(bin.to_str().ok_or("Unknown launcher")?);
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
        let before = read(home, &path)?;
        let restore_link = if remove && path == bin {
            legacy.take()
        } else {
            None
        };
        let after = if restore_link.is_some() || (remove && retired && path == bin) {
            None
        } else if remove {
            image(&saved.unwrap()["before"])?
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
    let enable = || -> Result<()> {
        if let Some(id) = &project {
            crate::predict::configure_project(store, "managed", Some(id))?;
            println!("Managed mode enabled. Check hint progress with umbra status.");
        }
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
                "Already current · installed files match. Client delivery is checked separately."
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
                "{} · review account-wide changes before running umbra setup --apply.",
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
