//! Bound stdout, stderr and lifetime for child processes.
use std::{
    io::{self, Read},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};
// Match the coordinator's 1 MiB per-stream limit. Never block on a full stderr pipe.
pub(crate) const LIMIT: usize = 1024 * 1024;
#[cfg(test)]
fn capture(stream: impl Read) -> io::Result<Vec<u8>> {
    read_bounded(stream, LIMIT)
}
pub(crate) fn read_bounded(stream: impl Read, limit: usize) -> io::Result<Vec<u8>> {
    let mut data = Vec::new();
    stream.take((limit + 1) as u64).read_to_end(&mut data)?;
    if data.len() > limit {
        return Err(io::Error::other("ENOBUFS"));
    }
    Ok(data)
}

#[derive(Debug)]
pub(crate) struct Output {
    pub(crate) code: i32,
    pub(crate) stdout: Vec<u8>,
    pub(crate) stderr: Vec<u8>,
}
pub(crate) fn execute(cmd: Command, budget: Duration) -> io::Result<Output> {
    execute_with_limit(cmd, budget, LIMIT)
}
pub(crate) fn execute_with_limit(
    cmd: Command,
    budget: Duration,
    limit: usize,
) -> io::Result<Output> {
    execute_input(cmd, budget, limit, Stdio::null())
}
pub(crate) fn execute_input(
    mut cmd: Command,
    budget: Duration,
    limit: usize,
    input: Stdio,
) -> io::Result<Output> {
    let mut child = cmd
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let out = child.stdout.take().unwrap();
    let err = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let stdout_tx = tx.clone();
    let reader = thread::spawn(move || {
        let _ = stdout_tx.send((read_bounded(out, limit), true));
    });
    let other = thread::spawn(move || {
        let _ = tx.send((read_bounded(err, LIMIT), false));
    });
    let deadline = Instant::now() + budget;
    let mut run = || -> io::Result<Output> {
        let mut output = Vec::new();
        let mut errors = Vec::new();
        for _ in 0..2 {
            let (data, stdout) = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .map_err(|_| io::Error::other("ETIMEDOUT"))?;
            if stdout {
                output = data?;
            } else {
                errors = data?;
            }
        }
        while Instant::now() < deadline {
            if let Some(status) = child.try_wait()? {
                return Ok(Output {
                    code: status.code().unwrap_or(2),
                    stdout: output,
                    stderr: errors,
                });
            }
            thread::sleep(Duration::from_millis(1));
        }
        Err(io::Error::other("ETIMEDOUT"))
    };
    let result = run();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        let _ = reader.join();
        let _ = other.join();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_output() {
        assert_eq!(capture(vec![1; LIMIT].as_slice()).unwrap().len(), LIMIT);
        assert!(capture(io::repeat(1)).is_err());
    }
    #[test]
    fn timeout_reaps_child() {
        let mut cmd = Command::new("/bin/sleep");
        cmd.arg("3");
        assert_eq!(
            execute(cmd, Duration::from_millis(25))
                .unwrap_err()
                .to_string(),
            "ETIMEDOUT"
        );
    }
}
