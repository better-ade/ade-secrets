//! Running the store and clipboard tools. Arguments go straight to `Command`, never through a shell; a value travels
//! on the child's stdin, and the child's output is read into a buffer sized before the read, wiped on drop.

use crate::exit::{capturing, Exit, Res};
use crate::os;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use zeroize::{Zeroize, Zeroizing};

/// The most a tool may print for one value (1 MiB); more is a failed read.
pub const CAP: usize = 1 << 20;

/// A tool with its arguments: stdin from this process, stdout and stderr to /dev/null (change them before `run`).
pub fn tool<I, S>(prog: &str, args: I) -> Command
where
    I: IntoIterator<Item = S>,
    S: AsRef<OsStr>,
{
    let mut c = Command::new(prog);
    c.args(args).stdin(Stdio::inherit()).stdout(Stdio::null()).stderr(Stdio::null());
    c
}

/// Where the script leaves a tool's stderr alone: the terminal, or nowhere inside a vault action.
pub fn shown() -> Stdio {
    if capturing() {
        Stdio::null()
    } else {
        Stdio::inherit()
    }
}

/// The script's `trap 'exit 130' INT TERM HUP`: once the foreground tool is done, a caught signal ends the command.
pub fn check_interrupt() -> Res {
    if os::caught() {
        Err(Exit::interrupted())
    } else {
        Ok(())
    }
}

fn start(mut c: Command, input: Option<&[u8]>) -> Option<Child> {
    if input.is_some() {
        c.stdin(Stdio::piped());
    }
    let mut child = c.spawn().ok()?;
    if let (Some(data), Some(mut sin)) = (input, child.stdin.take()) {
        let _p = os::SigpipeIgnored::new(); // a tool that stops reading fails the write, not this process
        let _ = sin.write_all(data);
    }
    Some(child)
}

/// Run a tool to its end, `input` on its stdin; true when it exits 0.
pub fn run(c: Command, input: Option<&[u8]>) -> Res<bool> {
    let ok = match start(c, input) {
        Some(mut child) => child.wait().map(|s| s.success()).unwrap_or(false),
        None => false,
    };
    check_interrupt()?;
    Ok(ok)
}

/// Run a tool and keep its stdout, as `$(...)` keeps it: NUL bytes dropped, trailing newlines trimmed. Returns the
/// tool's status, whether it printed more than CAP bytes, and the bytes; over CAP, nothing is kept (what was read is
/// wiped) and the tool is killed.
pub fn capture_capped(mut c: Command, input: Option<&[u8]>) -> Res<(bool, bool, Zeroizing<Vec<u8>>)> {
    c.stdout(Stdio::piped());
    let mut buf = Zeroizing::new(vec![0u8; CAP]);
    let mut len = 0;
    let mut over = false;
    let ok = match start(c, input) {
        Some(mut child) => {
            if let Some(mut out) = child.stdout.take() {
                loop {
                    let r = if len < CAP {
                        out.read(&mut buf[len..])
                    } else {
                        let mut one = Zeroizing::new([0u8; 1]);
                        let r = out.read(&mut one[..]);
                        over = matches!(r, Ok(1));
                        if over {
                            break;
                        }
                        r
                    };
                    match r {
                        Ok(0) => break,
                        Ok(n) => len += n,
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        Err(_) => break,
                    }
                }
            }
            if over {
                let _ = child.kill();
            }
            child.wait().map(|s| s.success()).unwrap_or(false)
        }
        None => false,
    };
    if over {
        buf.zeroize();
    }
    check_interrupt()?;
    buf.truncate(len);
    buf.retain(|&b| b != 0);
    while buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok((ok, over, buf))
}

/// `capture_capped` with one status: false also when the tool printed more than CAP bytes (then nothing is kept).
pub fn capture(c: Command, input: Option<&[u8]>) -> Res<(bool, Zeroizing<Vec<u8>>)> {
    let (ok, over, buf) = capture_capped(c, input)?;
    Ok((ok && !over, buf))
}

/// `capture` with a deadline (the 1password store's `op`): `input` on the tool's stdin (else /dev/null), its stdout
/// kept as `capture` keeps it, its stderr dropped. None when the deadline passed first: the tool is killed (SIGKILL)
/// and reaped, and what it printed is wiped. Over CAP bytes is a failed run, nothing kept.
pub fn capture_until(mut c: Command, input: Option<&[u8]>, deadline: Instant) -> Res<Option<(bool, Zeroizing<Vec<u8>>)>> {
    c.stdin(if input.is_some() { Stdio::piped() } else { Stdio::null() }).stdout(Stdio::piped()).stderr(Stdio::null());
    let failed = || Ok(Some((false, Zeroizing::new(Vec::new()))));
    let Ok(mut child) = c.spawn() else { return failed() };
    let stop = |child: &mut Child| {
        let _ = child.kill();
        let _ = child.wait();
    };
    if let (Some(data), Some(sin)) = (input, child.stdin.take()) {
        let written = os::write_until(&sin, data, deadline);
        drop(sin); // the tool sees the end of its input
        if !written && Instant::now() >= deadline {
            stop(&mut child);
            return Ok(None);
        }
    }
    let mut buf = Zeroizing::new(vec![0u8; CAP + 1]);
    let mut len = 0;
    let end = match child.stdout.take() {
        Some(out) => os::read_until(&out, &mut buf, &mut len, deadline),
        None => os::ReadEnd::Eof,
    };
    match end {
        os::ReadEnd::Eof | os::ReadEnd::Failed => {}
        os::ReadEnd::Full => {
            stop(&mut child);
            check_interrupt()?;
            return failed();
        }
        os::ReadEnd::Deadline => {
            stop(&mut child);
            return Ok(None);
        }
        os::ReadEnd::Interrupted => {
            stop(&mut child);
            return Err(Exit::interrupted());
        }
    }
    let ok = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success(),
            Ok(None) => {}
            Err(_) => break false,
        }
        if Instant::now() >= deadline {
            stop(&mut child);
            return Ok(None);
        }
        if os::caught() {
            stop(&mut child);
            return Err(Exit::interrupted());
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    check_interrupt()?;
    buf.truncate(len);
    buf.retain(|&b| b != 0);
    while buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok(Some((ok, buf)))
}

/// Text output (no value in it): stdout as captured (nothing over CAP bytes).
pub fn text(c: Command, input: Option<&[u8]>) -> Res<(bool, String)> {
    let (ok, out) = capture(c, input)?;
    Ok((ok, String::from_utf8_lossy(&out).into_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    // a file of n bytes of 'x', for `cat` to print
    fn fixture(n: usize) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("ade-secrets-cap-{}-{n}", std::process::id()));
        std::fs::write(&p, vec![b'x'; n]).unwrap();
        p
    }
    #[test]
    fn output_of_cap_bytes_is_kept_whole() {
        let p = fixture(CAP);
        let r = capture_capped(tool("cat", [&p]), None);
        let _ = std::fs::remove_file(&p);
        let (ok, over, out) = r.unwrap_or_else(|_| panic!("capture failed"));
        assert!(ok && !over);
        assert_eq!(out.len(), CAP);
        assert!(out.iter().all(|&b| b == b'x'));
    }
    #[test]
    fn output_over_cap_bytes_is_flagged_and_nothing_is_kept() {
        let p = fixture(CAP + 1);
        let capped = capture_capped(tool("cat", [&p]), None);
        let plain = capture(tool("cat", [&p]), None);
        let _ = std::fs::remove_file(&p);
        let (_, over, out) = capped.unwrap_or_else(|_| panic!("capture failed"));
        assert!(over);
        assert!(out.is_empty(), "the {} bytes read were handed out", out.len());
        let (ok, out) = plain.unwrap_or_else(|_| panic!("capture failed"));
        assert!(!ok && out.is_empty());
    }
}
