//! Render a bounded window even when the transcript is much larger than memory.
use crate::Result;
use regex_lite::Regex;
use serde_json::Value;
use std::{
    collections::VecDeque,
    fs::OpenOptions,
    io::{BufRead, BufReader, Read},
    os::unix::fs::OpenOptionsExt,
    path::Path,
};
pub struct Scrubber(Vec<Regex>);
impl Scrubber {
    pub fn new() -> Result<Self> {
        let specs: Vec<(String, String)> =
            serde_json::from_str(include_str!("../resources/secrets.json"))?;
        let mut rules = Vec::new();
        for (pattern, flags) in specs {
            let pattern = pattern.replace("\\/", "/");
            rules.push(
                regex_lite::RegexBuilder::new(&pattern)
                    .case_insensitive(flags.contains('i'))
                    .build()?,
            );
        }
        Ok(Self(rules))
    }
    pub fn clean(&self, input: &str, max: usize) -> String {
        let mut text = input.split_whitespace().collect::<Vec<_>>().join(" ");
        for rule in &self.0 {
            if let std::borrow::Cow::Owned(redacted) = rule.replace_all(
                &text,
                if rule.as_str().contains("Bearer") {
                    "Bearer [REDACTED]"
                } else {
                    "[REDACTED]"
                },
            ) {
                text = redacted
            }
        }
        text.retain(|ch| !ch.is_control());
        if let Some((i, _)) = text.char_indices().nth(max - 1)
            && text[i..].chars().nth(1).is_some()
        {
            text.truncate(i);
            text.push('…')
        }
        text
    }
    fn line(&self, index: usize, raw: &str) -> Result<(usize, String)> {
        let row: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        let step = ["step_index", "stepIdx", "step"]
            .iter()
            .find_map(|&k| {
                row[k]
                    .as_u64()
                    .and_then(|n| usize::try_from(n).ok())
                    .or_else(|| row[k].as_str()?.parse().ok())
            })
            .unwrap_or(index);
        let role = self.clean(
            row["type"]
                .as_str()
                .or_else(|| row["role"].as_str())
                .unwrap_or("entry"),
            64,
        );
        let mut parts = vec![];
        for key in ["content", "message", "raw"] {
            let value = &row[key];
            if value.is_null() {
                continue;
            }
            let rendered = match value.as_str() {
                Some(s) => self.clean(s, 280),
                None => self.clean(&value.to_string(), 280),
            };
            if !rendered.is_empty() {
                parts.push(rendered)
            }
        }
        if let Some(calls) = row["tool_calls"].as_array() {
            let tools = calls
                .iter()
                .filter_map(|t| t["name"].as_str())
                .take(12)
                .map(|s| self.clean(s, 64))
                .collect::<Vec<_>>();
            if !tools.is_empty() {
                parts.push(format!("tools: {}", tools.join(", ")))
            }
        }
        if row.is_null() {
            parts.push(self.clean(raw, 280))
        }
        if parts.is_empty() {
            parts.push("(no text)".into())
        }
        Ok((
            step,
            format!("[step {step}] ({role}) {}", parts.join(" | ")),
        ))
    }
}
fn window(mut reader: impl BufRead, wanted: Option<usize>, ctx: usize) -> Result<Vec<String>> {
    let scrub = Scrubber::new()?;
    let mut recent = VecDeque::new();
    let mut fallback = Vec::new();
    let mut matched = None;
    let mut raw = Vec::new();
    let mut index = 0;
    loop {
        raw.clear();
        const LIMIT: u64 = 8 * 1024 * 1024;
        let n = reader
            .by_ref()
            .take(LIMIT + 1)
            .read_until(b'\n', &mut raw)?;
        if n == 0 {
            break;
        }
        if n as u64 > LIMIT {
            return Err("Transcript row exceeds 8 MiB".into());
        }
        let input = std::str::from_utf8(&raw)?.trim();
        if input.is_empty() {
            continue;
        }
        let (step, text) = scrub.line(index, input)?;
        if let Some(target) = wanted {
            if matched.is_none() && recent.len() > ctx {
                recent.pop_front();
            }
            recent.push_back(text);
            if matched.is_none() && step == target {
                matched = Some(index)
            }
            if matched.is_none() && index == target {
                fallback.extend(recent.iter().cloned())
            }
            if matched.is_none() && index > target && index - target <= ctx {
                fallback.push(recent.back().unwrap().clone())
            }
            if matched.is_some_and(|center| index - center == ctx) {
                break;
            }
        } else {
            if recent.len() == 5 {
                recent.pop_front();
            }
            recent.push_back(text)
        }
        index += 1;
    }
    if matched.is_none() && !fallback.is_empty() {
        return Ok(fallback);
    }
    Ok(recent.into_iter().collect())
}
pub fn run(args: &[&str]) -> Result<()> {
    let (mut path, mut wanted, mut context) = (None, None, 3usize);
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "--step" => wanted = Some(args.next().ok_or("Missing step")?.parse::<usize>()?),
            "--context" => context = args.next().ok_or("Missing context")?.parse()?,
            s if s.starts_with("--step=") => wanted = Some(s[7..].parse()?),
            s if s.starts_with("--context=") => context = s[10..].parse()?,
            s if !s.starts_with('-') && path.is_none() => path = Some(Path::new(s)),
            _ => return Err("Invalid transcript arguments".into()),
        }
    }
    if context > 50 || wanted.is_some_and(|n| n > 1_000_000) {
        return Err("Invalid transcript window".into());
    }
    let file=OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NONBLOCK.bits() as i32).open(path.ok_or("Missing path")?).map_err(|_|"Transcript file not found. Hint: Run umbra why <file> to discover transcript paths.")?;
    if !file.metadata()?.is_file() {
        return Err("Expected a JSONL file".into());
    }
    let lines = window(BufReader::new(file), wanted, context)?;
    if lines.is_empty() {
        println!("Transcript is empty.")
    }
    for line in lines {
        println!("{line}")
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn transcript_windows() {
        let input = (0..12)
            .map(|n| format!("{{\"step\":{},\"content\":\"line {n}\"}}\n", n + 7))
            .collect::<String>();
        for (step, ctx, expected) in [
            (None, 0, vec![7, 8, 9, 10, 11]),
            (Some(8), 1, vec![0, 1, 2]),
            (Some(5), 1, vec![4, 5, 6]),
            (Some(99), 2, vec![9, 10, 11]),
            (Some(99), 0, vec![11]),
            (Some(18), 0, vec![11]),
            (Some(1), 0, vec![1]),
        ] {
            let lines = window(input.as_bytes(), step, ctx).unwrap();
            assert_eq!(
                lines,
                expected
                    .iter()
                    .map(|n| format!("[step {}] (entry) line {n}", n + 7))
                    .collect::<Vec<_>>()
            );
        }
    }
    #[test]
    fn redact_before_clipping() {
        let data = format!(
            "{} Bearer ABCDEFGHIJKLMNOPQRST\npostgresql://u:abcdefgh@host\n{{\"role\":\"API_KEY=abcdefghi\",\"tool_calls\":[{{\"name\":\"sk-1234567890123456789012\"}}]}}",
            "x".repeat(266)
        );
        let lines = window(data.as_bytes(), None, 3).unwrap().join("\n");
        for secret in ["ABCDE", "abcdef", "12345678"] {
            assert!(!lines.contains(secret))
        }
        assert!(lines.contains("[REDACTED]"))
    }
}
