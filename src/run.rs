//! Running the store and clipboard tools. Arguments go straight to `Command`, never through a shell; a value travels
//! on the child's stdin, and the child's output is read into a buffer sized before the read, wiped on drop.

use crate::exit::{capturing, Exit, Res};
use crate::os;
use std::ffi::OsStr;
use std::io::{ErrorKind, Read, Write};
use std::process::{Child, Command, Stdio};
use zeroize::Zeroizing;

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

/// Run a tool and keep its stdout, as `$(...)` keeps it: NUL bytes dropped, trailing newlines trimmed. False also
/// when it prints more than CAP bytes.
pub fn capture(mut c: Command, input: Option<&[u8]>) -> Res<(bool, Zeroizing<Vec<u8>>)> {
    c.stdout(Stdio::piped());
    let mut buf = Zeroizing::new(vec![0u8; CAP]);
    let mut len = 0;
    let ok = match start(c, input) {
        Some(mut child) => {
            let mut over = false;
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
            let status = child.wait().map(|s| s.success()).unwrap_or(false);
            status && !over
        }
        None => false,
    };
    check_interrupt()?;
    buf.truncate(len);
    buf.retain(|&b| b != 0);
    while buf.last() == Some(&b'\n') {
        buf.pop();
    }
    Ok((ok, buf))
}

/// Text output (no value in it): the first CAP bytes of stdout, as captured.
pub fn text(c: Command, input: Option<&[u8]>) -> Res<(bool, String)> {
    let (ok, out) = capture(c, input)?;
    Ok((ok, String::from_utf8_lossy(&out).into_owned()))
}
