//! No store, project, subprocess, terminal input or network required.
use std::io::{self, IsTerminal, Write};

pub fn run(args: &[&str]) -> io::Result<i32> {
    let mut out = io::stdout().lock();
    let edit = match args {
        ["--html"] => {
            out.write_all(include_bytes!("../docs/demo.html"))?;
            return Ok(0);
        }
        [] => false,
        ["--edit"] => true,
        _ => {
            eprintln!("Usage: umbra demo [--edit | --html]");
            return Ok(2);
        }
    };
    let color = out.is_terminal()
        && std::env::var_os("NO_COLOR").is_none()
        && std::env::var("TERM").is_ok_and(|t| t != "dumb");
    let ink = |code| if color { code } else { "" };
    let mint = ink("\x1b[1;38;2;116;235;211m");
    let warm = ink("\x1b[1;38;2;255;195;151m");
    let reset = ink("\x1b[0m");
    let actual = if edit { "edit" } else { "inspect" };
    let hit = crate::predict::reports::demo_hit(actual);
    let result = if hit { "MATCH" } else { "MISS" };
    let accent = if hit { mint } else { warm };
    let marker = |selected| if selected { "◉" } else { "○" };
    writeln!(
        out,
        "
  {mint}U M B R A{reset}    /    synthetic replay    /    shadow

  {mint}01{reset}   A test fails in calc.py
       Umbra predicts a read. The agent decides.

                        ╭── {} inspect caller
       check failed ────┤
                        ╰── {} edit code

       {accent}{result}{reset}   forecast  inspect   ·   observed  {actual}
       A match alone cannot tell us if it helped.

  {mint}02{reset}   Three agents, one change
       Codex         writes calc.py
       Antigravity   waits for the writer
       Hermes        reads calc.py:1

  {mint}03{reset}   Same inputs, same approved check
       Codex         ──╮
       Antigravity   ──┼── {mint}1 run{reset}   ·   2 observers
       Hermes        ──╯
       New inputs    ───── {warm}review required{reset}

  No files changed. No agent calls. No history recorded.
  {}   ·   umbra demo --html > demo.html",
        marker(hit),
        marker(!hit),
        if edit {
            "umbra demo"
        } else {
            "umbra demo --edit"
        }
    )?;
    Ok(0)
}
