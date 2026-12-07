//! The terminal. Prompts go to /dev/tty itself (never stdout or stderr), so they show inside the vault too. Each
//! prompt opens /dev/tty and closes it again, so no terminal is held open when the clipboard clearer forks.

use crate::exit::{Exit, Res};
use crate::os::{self, Mode, Ready};
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// The longest line a prompt keeps (a terminal line is far shorter); more is no value.
const LINE_CAP: usize = 1 << 20;

pub fn open() -> Option<File> {
    OpenOptions::new().read(true).write(true).open("/dev/tty").ok()
}

/// `printf ... >/dev/tty`
pub fn put(b: &[u8]) {
    if let Some(mut f) = open() {
        let _ = f.write_all(b);
    }
}

/// The terminal's settings now (`stty -g`), if there is a terminal.
pub fn mode() -> Option<Mode> {
    open().and_then(|f| os::tty_mode(&f))
}

pub fn set_mode(m: &Mode) -> bool {
    open().is_some_and(|f| os::set_tty_mode(&f, m))
}

/// Puts the terminal's settings back on drop (an early return too), in the process that changed them only.
pub struct Restore {
    mode: Mode,
    pid: u32,
}

impl Restore {
    pub fn new(mode: Mode) -> Restore {
        Restore { mode, pid: std::process::id() }
    }
}

impl Drop for Restore {
    fn drop(&mut self) {
        if std::process::id() == self.pid {
            set_mode(&self.mode);
        }
    }
}

enum Got {
    Byte(u8),
    Eof,
    Timeout,
}

/// One byte from the terminal, before `deadline`; a caught Ctrl-C, TERM or HUP is exit 130.
fn byte(f: &mut File, deadline: Option<Instant>) -> Res<Got> {
    loop {
        if os::caught() {
            return Err(Exit::interrupted());
        }
        let step = Duration::from_millis(100);
        let wait = match deadline {
            Some(d) => {
                let now = Instant::now();
                if now >= d {
                    return Ok(Got::Timeout);
                }
                (d - now).min(step)
            }
            None => step,
        };
        match os::wait_readable(f, Some(wait.as_millis().max(1) as u64)) {
            Ready::Timeout | Ready::Interrupted => continue,
            Ready::Yes => {}
        }
        let mut b = [0u8; 1];
        match f.read(&mut b) {
            Ok(0) => return Ok(Got::Eof),
            Ok(_) => return Ok(Got::Byte(b[0])),
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => continue,
            Err(_) => return Ok(Got::Eof),
        }
    }
}

/// `IFS= read -r` on the terminal: one line, NUL bytes skipped; None at EOF before a newline (or a line too long).
fn line_into(f: &mut File, v: &mut Vec<u8>) -> Res<bool> {
    loop {
        match byte(f, None)? {
            Got::Byte(b'\n') => return Ok(true),
            Got::Byte(0) => {}
            Got::Byte(b) => {
                if v.len() == v.capacity() {
                    return Ok(false);
                }
                v.push(b);
            }
            Got::Eof | Got::Timeout => return Ok(false),
        }
    }
}

/// read_hidden: one line, echo off before the prompt shows; the terminal is put back after it, and on Ctrl-C
/// (exit 130). None: no line was read.
pub fn read_hidden(prompt: &str) -> Res<Option<Zeroizing<Vec<u8>>>> {
    let cannot = || Exit::failed("cannot hide the input here");
    let mut f = open().ok_or_else(cannot)?;
    let old = os::tty_mode(&f).ok_or_else(cannot)?;
    if !os::set_tty_mode(&f, &old.hidden()) {
        return Err(cannot());
    }
    let back = Restore::new(old);
    let catch = os::Catch::new();
    let _ = f.write_all(prompt.as_bytes());
    let mut v = Zeroizing::new(Vec::with_capacity(LINE_CAP));
    let got = line_into(&mut f, &mut v)?;
    drop(back);
    drop(catch);
    let _ = f.write_all(b"\n");
    Ok(got.then_some(v))
}

/// read_line: one visible line. None: no line was read.
pub fn read_line(prompt: &[u8]) -> Res<Option<Vec<u8>>> {
    let Some(mut f) = open() else { return Ok(None) };
    let old = os::tty_mode(&f);
    if let Some(m) = old {
        os::set_tty_mode(&f, &m.visible());
    }
    let _back = old.map(Restore::new);
    let _ = f.write_all(prompt);
    let mut v = Vec::with_capacity(4096);
    let got = line_into(&mut f, &mut v)?;
    Ok(got.then_some(v))
}

/// How `read -rsn N [-t S]` ended.
#[derive(PartialEq, Eq, Debug)]
pub enum End {
    Done,
    Newline,
    Eof,
    Timeout,
}

/// `IFS= read -rsn N [-t S]` on the terminal: up to `n` keys, unechoed, within `timeout`.
pub fn keys(n: usize, timeout: Option<Duration>) -> Res<(Vec<u8>, End)> {
    let Some(mut f) = open() else { return Ok((Vec::new(), End::Eof)) };
    let old = os::tty_mode(&f);
    if let Some(m) = old {
        os::set_tty_mode(&f, &m.key());
    }
    let _back = old.map(Restore::new);
    let deadline = timeout.map(|t| Instant::now() + t);
    let mut v = Vec::new();
    while v.len() < n {
        match byte(&mut f, deadline)? {
            Got::Byte(b'\n') | Got::Byte(b'\r') => return Ok((v, End::Newline)),
            Got::Byte(0) => {}
            Got::Byte(b) => v.push(b),
            Got::Eof => return Ok((v, End::Eof)),
            Got::Timeout => return Ok((v, End::Timeout)),
        }
    }
    Ok((v, End::Done))
}

/// v_key: a prompt, one key, and the key echoed with a newline. "" for Enter or EOF.
pub fn v_key(prompt: &[u8]) -> Res<Vec<u8>> {
    put(prompt);
    let (k, _) = keys(1, None)?;
    let mut echo = k.clone();
    echo.push(b'\n');
    put(&echo);
    Ok(k)
}
