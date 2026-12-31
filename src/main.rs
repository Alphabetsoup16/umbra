//! Native Umbra operations in one executable.
#![forbid(unsafe_code)]
mod audit;
mod cli;
mod demo;
mod encoding;
mod event;
mod grants;
mod history;
mod hooks;
mod lessons;
mod lifecycle;
mod navigation;
mod predict;
mod recovery;
mod runner;
mod setup;
mod status;
mod store;
mod transcript;
mod update;
mod writer;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
use serde_json::{Value, json};
use std::env;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process;

fn category(mode: Option<&str>, testing: bool) -> &'static str {
    match mode {
        Some("off") => "off",
        Some("test") => "test",
        _ if testing => "test",
        _ => "",
    }
}

fn value(key: &str) -> Option<OsString> {
    env::var_os(key).filter(|s| !s.is_empty())
}

mod subprocess;
use subprocess::*;
mod dispatch;
fn main() {
    process::exit(dispatch::launch().unwrap_or_else(|err| {
        eprintln!("Umbra coordination unavailable {err}");
        2
    }));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn isolation_precedence() {
        for lab in [true, false] {
            assert_eq!(category(Some("off"), lab), "off");
            assert_eq!(category(Some("test"), lab), "test");
            for mode in [None, Some(""), Some("shadow"), Some("private")] {
                assert_eq!(category(mode, lab), if lab { "test" } else { "" });
            }
        }
    }
}
