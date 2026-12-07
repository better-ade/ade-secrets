//! `ade-secrets vault`: the full-screen terminal vault (lib/vault.sh). Every value goes through the same paths as
//! the commands (the hidden prompt, the clipboard, the store tools on stdin). The screen shows names, kinds, used-by,
//! rotation age, notes and messages, never a value, except the opt-in timed reveal. For the age store the vault keeps
//! the identity in its own memory once unlocked (u), and forgets it on l, after IDLE seconds without a key, and on exit.

use crate::clip::{self, ClearOnDrop};
use crate::cmd::{self, age, now, pad, valid_label, valid_name};
use crate::exit::{captured, say, Exit, Res};
use crate::meta;
use crate::os;
use crate::run;
use crate::store::{join, Kind, Store};
use crate::tty::{self, End};
use std::fs::{self, File};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const REVEAL_SECONDS: u64 = 10;
const LIVE_TIMEOUT: u64 = 30;
const ESC: u8 = 0x1b;

/// is_num: `^[1-9][0-9]{0,11}$`, the only text from meta or the environment used as a number
fn is_num(s: &[u8]) -> Option<i64> {
    let ok = !s.is_empty() && s.len() <= 12 && (b'1'..=b'9').contains(&s[0]) && s.iter().all(u8::is_ascii_digit);
    if ok {
        std::str::from_utf8(s).ok()?.parse().ok()
    } else {
        None
    }
}

fn env(v: &str) -> Option<Vec<u8>> {
    use std::os::unix::ffi::OsStringExt;
    std::env::var_os(v).filter(|s| !s.is_empty()).map(|s| s.into_vec())
}

/// v_clean: text from a file or the keyboard without control characters, before it is drawn or stored
pub fn v_clean(b: &[u8]) -> Vec<u8> {
    b.iter().copied().filter(|&c| c >= 0x20 && c != 0x7f).collect()
}

/// v_clean_lines: the same, newlines kept
fn v_clean_lines(b: &[u8]) -> Vec<u8> {
    b.iter().copied().filter(|&c| c == b'\n' || (c >= 0x20 && c != 0x7f)).collect()
}

/// `head -1`: the first line of a file (with its newline), None when it cannot be read
fn first_line(p: &std::path::Path) -> Option<Vec<u8>> {
    let mut f = File::open(p).ok()?;
    let mut v = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            return Some(v);
        }
        if let Some(i) = buf[..n].iter().position(|&c| c == b'\n') {
            v.extend_from_slice(&buf[..=i]);
            return Some(v);
        }
        v.extend_from_slice(&buf[..n]);
    }
}

/// `[ -s file ]`
fn non_empty(p: &std::path::Path) -> bool {
    fs::metadata(p).is_ok_and(|m| m.len() > 0)
}

/// base64url without padding (python3's `secrets.token_urlsafe`)
fn base64url(b: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::with_capacity(b.len() * 4 / 3 + 3);
    for c in b.chunks(3) {
        let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
        let k = c.len() + 1;
        for i in 0..k {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

/// The generator: 32 random bytes from /dev/urandom as base64url, 43 characters.
fn generate() -> Res<Zeroizing<Vec<u8>>> {
    let mut b = Zeroizing::new([0u8; 32]);
    File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut b[..]))
        .map_err(|_| Exit::failed("could not generate a value"))?;
    Ok(Zeroizing::new(base64url(&b[..]).into_bytes()))
}

/// The live test's child: the value on its stdin, its output nowhere.
fn quiet(c: &mut Command) -> std::io::Result<std::process::Child> {
    c.stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
}

/// live_test: the user's confirmed line, the value on its stdin, its output nowhere, at most LIVE_TIMEOUT seconds.
fn live_test(line: &[u8], val: &[u8]) -> Res<bool> {
    use std::os::unix::ffi::OsStrExt;
    let line = std::ffi::OsStr::from_bytes(line);
    let spawned = quiet(Command::new("/bin/sh").arg("-c").arg(line));
    let Ok(mut child) = spawned else { return Ok(false) };
    let deadline = Instant::now() + Duration::from_secs(LIVE_TIMEOUT);
    if let Some(sin) = child.stdin.take() {
        os::write_until(&sin, val, deadline);
    }
    loop {
        if os::caught() {
            os::terminate(child.id());
            let _ = child.wait();
            return Err(Exit::interrupted());
        }
        match child.try_wait() {
            Ok(Some(s)) => return Ok(s.success()),
            Ok(None) => {}
            Err(_) => return Ok(false),
        }
        if Instant::now() >= deadline {
            os::terminate(child.id());
            let _ = child.wait();
            return Ok(false);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Row {
    name: Vec<u8>,
    kind: Vec<u8>,
    used: Vec<u8>,
    rotated: i64,
}

/// Puts the screen and the terminal back when the vault ends, however it ends (the script's v_restore).
struct Screen {
    mode: os::Mode,
    pid: u32,
}

impl Drop for Screen {
    fn drop(&mut self) {
        if std::process::id() == self.pid {
            tty::set_mode(&self.mode);
            tty::put(b"\x1b[?1049l");
        }
    }
}

struct Vault {
    st: Store,
    rotate_days: i64,
    reveal: bool,
    idle: u64,
    idle_text: String,
    notes: PathBuf,
    live: PathBuf,
    store_line: String,
    left: Vec<u8>,
    sel: i64,
    filter: Vec<u8>,
    msg: Vec<u8>,
    overdue: Vec<Vec<u8>>,
    rows: Vec<Row>,
}

impl Vault {
    fn cur(&self) -> Option<String> {
        let r = self.rows.get(usize::try_from(self.sel).ok()?)?;
        Some(String::from_utf8_lossy(&r.name).into_owned())
    }

    fn load(&mut self) {
        self.rows.clear();
        self.overdue.clear();
        let t = now();
        let limit = self.rotate_days * 86400;
        let f = self.filter.to_ascii_lowercase();
        if !self.st.home.meta.is_file() {
            return;
        }
        for l in meta::store_lines(&self.st.home.meta, self.st.kind.name()) {
            let n = l.field(1);
            // a name is a file name under notes/ and tests/: a line whose name breaks the name rule is not loaded
            if n.is_empty() || valid_name(n).is_err() {
                continue;
            }
            let r = is_num(l.field(6)).unwrap_or(0);
            if t - r >= limit {
                self.overdue.push(n.to_vec());
            }
            if !f.is_empty() {
                let hay = [n, l.field(3), l.field(4)].join(&b' ').to_ascii_lowercase();
                if !hay.windows(f.len()).any(|w| w == f.as_slice()) {
                    continue;
                }
            }
            self.rows.push(Row { name: n.to_vec(), kind: l.field(3).to_vec(), used: l.field(4).to_vec(), rotated: r });
        }
        let len = self.rows.len() as i64;
        if self.sel >= len {
            self.sel = len - 1;
        }
        if self.sel < 0 {
            self.sel = 0;
        }
    }

    fn draw(&self) {
        let t = now();
        let limit = self.rotate_days * 86400;
        let mut o: Vec<u8> = Vec::with_capacity(4096);
        let lock = match (self.st.kind, self.st.age_id.is_some()) {
            (Kind::Age, true) => " - unlocked (this vault only)",
            (Kind::Age, false) => " - locked",
            _ => "",
        };
        o.extend_from_slice(b"\x1b[H\x1b[2J");
        o.extend_from_slice(format!("ade-secrets vault - {} store - {} entries{lock}\n", self.st.kind, self.rows.len()).as_bytes());
        o.extend_from_slice(self.store_line.as_bytes());
        o.push(b'\n');
        if !self.left.is_empty() {
            o.extend_from_slice(&self.left);
            o.push(b'\n');
        }
        if !self.overdue.is_empty() {
            let n = self.overdue.len();
            o.extend_from_slice(
                format!("rotate: {n} {} past {} days: ", if n == 1 { "key" } else { "keys" }, self.rotate_days).as_bytes(),
            );
            o.extend_from_slice(&self.overdue.join(&b' '));
            o.push(b'\n');
        }
        if !self.filter.is_empty() {
            o.extend_from_slice(b"search: ");
            o.extend_from_slice(&self.filter);
            o.push(b'\n');
        }
        o.extend_from_slice(b"\n  ");
        pad(&mut o, b"NAME", 24);
        o.push(b' ');
        pad(&mut o, b"KIND", 12);
        o.push(b' ');
        pad(&mut o, b"USED-BY", 16);
        o.push(b' ');
        pad(&mut o, b"ROTATED", 8);
        o.push(b'\n');
        for (i, r) in self.rows.iter().enumerate() {
            o.extend_from_slice(if i as i64 == self.sel { b"> " } else { b"  " });
            pad(&mut o, &r.name, 24);
            o.push(b' ');
            pad(&mut o, &r.kind, 12);
            o.push(b' ');
            pad(&mut o, &r.used, 16);
            o.push(b' ');
            pad(&mut o, age(t - r.rotated).as_bytes(), 8);
            o.push(b' ');
            if t - r.rotated >= limit {
                o.extend_from_slice(b"rotate!");
            }
            o.push(b'\n');
        }
        if self.rows.is_empty() {
            o.extend_from_slice(format!("  (no entries{}; a adds one)\n", if self.filter.is_empty() { "" } else { " match" }).as_bytes());
        }
        if let Some(cur) = self.cur() {
            let note = first_line(&join(&self.notes, &cur)).unwrap_or_else(|| b"-\n".to_vec());
            o.extend_from_slice(b"\nnote: ");
            o.extend_from_slice(&v_clean(&note));
            o.push(b'\n');
            let set = if non_empty(&join(&self.live, &cur)) { "set" } else { "none (t sets one)" };
            o.extend_from_slice(format!("live test: {set}\n").as_bytes());
        }
        o.extend_from_slice(
            b"\nenter copy  a add  r rotate  t test  n note  d delete  v reveal  / search  l lock  u unlock  q quit\n",
        );
        if !self.msg.is_empty() {
            o.extend_from_slice(&self.msg);
            o.push(b'\n');
        }
        tty::put(&o);
    }

    /// v_act: an action on a copy of the store, so a refusal or an error ends the action, not the vault; its last
    /// message (never a value) becomes the status line. Ctrl-C and the clipboard clearer end the whole vault.
    fn act(&mut self, f: impl FnOnce(&mut Store, &Vault) -> Res) -> Res {
        let mut st = self.st.clone();
        let (r, last) = captured(|| f(&mut st, self));
        drop(st);
        let m = match r {
            Err(e) if e.whole => return Err(e),
            Err(e) => e.msg.unwrap_or(last),
            Ok(()) => last,
        };
        let m = m.rsplit('\n').next().unwrap_or("").to_string();
        self.msg = m.into_bytes();
        Ok(())
    }

    fn unlock(&mut self) -> Res {
        if self.st.kind != Kind::Age {
            self.msg = format!("the {} store has no session to unlock", self.st.kind).into_bytes();
            return Ok(());
        }
        if !self.st.identity_file().is_file() {
            return self.act(|st, _| cmd::cmd_unlock(st));
        }
        tty::put(b"\n");
        let mut c = run::tool("age", [std::ffi::OsStr::new("-d"), self.st.identity_file().as_os_str()]);
        c.stderr(tty::open().map_or(Stdio::null(), Stdio::from));
        let (ok, id) = run::capture(c, None)?;
        if !ok || id.is_empty() {
            self.st.forget_identity();
            self.msg = b"wrong passphrase; still locked".to_vec();
            return Ok(());
        }
        self.st.age_id = Some(id);
        match self.st.recipient()? {
            Some(r) => self.st.age_r = Some(r),
            None => {
                self.st.forget_identity();
                self.msg = b"the age identity gives no recipient; still locked".to_vec();
                return Ok(());
            }
        }
        self.msg = format!("unlocked in this vault only (nothing on disk); locks after {} s idle, or l", self.idle_text).into_bytes();
        Ok(())
    }

    fn lock(&mut self, why: Option<&str>) {
        if self.st.kind != Kind::Age {
            self.msg = format!("the {} store has no session to lock", self.st.kind).into_bytes();
            return;
        }
        self.st.forget_identity();
        let after = why.map(|w| format!(" after {w}")).unwrap_or_default();
        self.msg = format!("locked{after}: the identity is gone from memory").into_bytes();
    }

    fn search(&mut self) -> Res {
        let Some(r) = tty::read_line(b"search: ")? else { return Ok(()) };
        self.filter = r;
        self.sel = 0;
        self.msg.clear();
        Ok(())
    }
}

fn need_cur(name: &Option<String>) -> Res<String> {
    name.clone().ok_or_else(|| Exit::failed("no entry selected"))
}

/// v_value: a value from the hidden prompt, the clipboard (cleared when the action ends) or the generator.
fn v_value(name: &str) -> Res<(Zeroizing<Vec<u8>>, bool, Option<ClearOnDrop>)> {
    let key = tty::v_key(b"value from (p)rompt, (c)lipboard or (g)enerate: ")?;
    let mut guard = None;
    let val = match key.as_slice() {
        b"p" => tty::read_hidden(&format!("value for {name} (hidden): "))?.ok_or_else(|| Exit::failed("no value read"))?,
        b"c" => {
            let c = clip::need()?;
            // the user put a key on the clipboard for this: it is cleared however this action ends
            guard = Some(ClearOnDrop::new(c));
            c.get()?
        }
        b"g" => generate()?,
        _ => return Err(Exit::failed("cancelled")),
    };
    let from_clip = guard.is_some();
    if val.is_empty() {
        return Err(Exit::failed("empty; nothing stored"));
    }
    if val.iter().any(|&c| c == b'\n' || c == b'\r') {
        let cleared = if from_clip { "; the clipboard is cleared" } else { "" };
        return Err(Exit::failed(format!("a value is one line; nothing stored{cleared}")));
    }
    Ok((val, from_clip, guard))
}

fn va_add(st: &mut Store) -> Res {
    let name = tty::read_line(b"name: ")?.ok_or_else(|| Exit::failed("cancelled"))?;
    let name = valid_name(&name)?.to_string();
    if st.meta_line(name.as_bytes()).is_some() {
        return Err(Exit::failed(format!("{name} exists; r rotates it")));
    }
    if let Some(other) = meta::same_but_case(&st.home.meta, name.as_bytes(), st.kind.name()) {
        return Err(Exit::failed(format!("{name} differs from the entry {} only in case; refused", String::from_utf8_lossy(&other))));
    }
    let kind = tty::read_line(b"kind [secret]: ")?.ok_or_else(|| Exit::failed("cancelled"))?;
    let kind = if kind.is_empty() { b"secret".to_vec() } else { kind };
    valid_label(&kind)?;
    let used = tty::read_line(b"used by [-]: ")?.ok_or_else(|| Exit::failed("cancelled"))?;
    let used = if used.is_empty() { b"-".to_vec() } else { used };
    valid_label(&used)?;
    st.need_open()?;
    let (val, from_clip, _clear) = v_value(&name)?;
    if !st.put_value(&name, &val, false, true, false)? {
        return Err(Exit::failed(format!("could not store {name} in the {} store", st.kind)));
    }
    drop(val);
    let t = now().to_string();
    meta::put(&st.home.meta, [name.as_bytes(), st.kind.name().as_bytes(), &kind, &used, t.as_bytes(), t.as_bytes(), b"no"]);
    st.record();
    let cleared = if from_clip { "; the clipboard is cleared" } else { "" };
    say(&format!("stored {name} in the {} store{cleared}", st.kind));
    Ok(())
}

fn va_rotate(st: &mut Store, v: &Vault, cur: &Option<String>) -> Res {
    let name = need_cur(cur)?;
    st.known(&name)?;
    st.need_open()?;
    let line = st.meta_line(name.as_bytes()).ok_or_else(|| Exit::failed(format!("no entry named {name}")))?;
    let helper = line.helper();
    tty::put(format!("rotate {name}: ").as_bytes());
    let (val, _, _clear) = v_value(&name)?;
    let test = join(&v.live, &name);
    let mut tested = false;
    if non_empty(&test) {
        // the command is a file anyone running as this user could change: show it and run only what the user saw
        let live = v_clean(&first_line(&test).unwrap_or_default());
        let mut prompt = format!("run the live test for {name}: ").into_bytes();
        prompt.extend_from_slice(&live);
        prompt.extend_from_slice(b" ? (y/N) ");
        if tty::v_key(&prompt)? != b"y" {
            return Err(Exit::failed("the live test was not run; not rotated, the old value is kept"));
        }
        tty::put(format!("testing the new value with the live test for {name} ...\n").as_bytes());
        if !live_test(&live, &val)? {
            return Err(Exit::failed(format!("the new value failed the live test for {name}; the old value is kept")));
        }
        tested = true;
    } else {
        let prompt = format!("{name} has no live test (t sets one); store the new value untested? (y/N) ");
        if tty::v_key(prompt.as_bytes())? != b"y" {
            return Err(Exit::failed("not rotated; the old value is kept"));
        }
    }
    if !st.put_value(&name, &val, helper, false, false)? {
        return Err(Exit::failed(format!("could not store the new value for {name}")));
    }
    drop(val);
    let t = now().to_string();
    meta::put(
        &st.home.meta,
        [name.as_bytes(), st.kind.name().as_bytes(), line.field(3), line.field(4), line.field(5), t.as_bytes(), line.field(7)],
    );
    let how = if tested { "the new value passed its live test" } else { "the new value is stored, untested" };
    say(&format!("rotated {name}: {how}"));
    Ok(())
}

/// va_test and va_note: one cleaned line in a file under the store's folder; empty removes it.
fn va_line(st: &Store, dir: &std::path::Path, cur: &Option<String>, prompt: String, what: &str) -> Res {
    let name = need_cur(cur)?;
    st.known(&name)?;
    let reply = tty::read_line(prompt.as_bytes())?.ok_or_else(|| Exit::failed("cancelled"))?;
    let reply = v_clean(&reply);
    let f = join(dir, &name);
    if reply.is_empty() {
        let _ = fs::remove_file(&f);
        say(&format!("{what} removed for {name}"));
    } else {
        let mut b = reply;
        b.push(b'\n');
        let _ = fs::write(&f, b);
        say(&format!("{what} saved for {name}"));
    }
    Ok(())
}

/// the opt-in timed reveal: off unless ADE_SECRETS_REVEAL=on, confirmed every time, cleared after 10 s (or a key)
fn va_reveal(st: &mut Store, v: &Vault, cur: &Option<String>) -> Res {
    let name = need_cur(cur)?;
    st.known(&name)?;
    if !v.reveal {
        return Err(Exit::failed("reveal is off (ADE_SECRETS_REVEAL=on enables it)"));
    }
    st.need_open()?;
    if tty::v_key(format!("show the value of {name} on screen for {REVEAL_SECONDS} s? (y/N) ").as_bytes())? != b"y" {
        return Err(Exit::failed("not shown"));
    }
    let val = match st.get_value(&name) {
        Ok(v) => v,
        Err(e) if e.whole => return Err(e),
        Err(_) => return Err(Exit::failed(format!("could not read {name}"))),
    };
    let head = format!("\x1b[H\x1b[2J\x1b[3J{name} (hidden in {REVEAL_SECONDS} s, or press a key):\n\n  ");
    let mut screen = Zeroizing::new(Vec::with_capacity(head.len() + val.len() + 1));
    screen.extend_from_slice(head.as_bytes());
    screen.extend_from_slice(&val);
    screen.push(b'\n');
    drop(val);
    tty::put(&screen);
    drop(screen);
    tty::keys(1, Some(Duration::from_secs(REVEAL_SECONDS)))?;
    tty::put(b"\x1b[H\x1b[2J\x1b[3J");
    say("hidden again");
    Ok(())
}

pub fn cmd_vault(args: &[Vec<u8>], st: Store) -> Res {
    if !args.is_empty() {
        return Err(Exit::usage("usage: ade-secrets vault"));
    }
    let rotate_days = env("ADE_SECRETS_ROTATE_DAYS").map_or(Some(90), |d| is_num(&d)).filter(|d| *d <= 3650).unwrap_or(90);
    let reveal = env("ADE_SECRETS_REVEAL").is_some_and(|r| r == b"on");
    let idle_raw = env("ADE_SECRETS_IDLE").unwrap_or_else(|| b"300".to_vec());
    let (idle, idle_text) = match std::str::from_utf8(&idle_raw).ok().filter(|s| s.bytes().all(|c| c.is_ascii_digit())) {
        Some(s) => match s.parse::<u64>() {
            Ok(n) if (1..=300).contains(&n) => (n, s.to_string()),
            _ => (300, "300".to_string()),
        },
        None => (300, "300".to_string()),
    };
    let home = st.home.clone();
    let notes = join(&join(&home.dir, "notes"), st.kind.name());
    let live = join(&join(&home.dir, "tests"), st.kind.name());
    crate::store::private_dir(&join(&home.dir, "notes"), true)?;
    crate::store::private_dir(&notes, true)?;
    crate::store::private_dir(&join(&home.dir, "tests"), true)?;
    crate::store::private_dir(&live, true)?;
    let store_line = format!(
        "store: {} ({}); to switch: ade-secrets store <name>, in your terminal)",
        st.kind,
        if st.recorded.is_some() { "recorded" } else { "from ADE_SECRETS_STORE, recorded on the first add" }
    );
    let left = v_clean_lines(st.left().join("\n").as_bytes());
    let mode = tty::mode().ok_or_else(|| Exit::failed("cannot use this terminal"))?;
    let _catch = os::Catch::new();
    let _screen = Screen { mode, pid: std::process::id() };
    tty::put(b"\x1b[?1049h");
    tty::set_mode(&mode.echo_off());
    let mut v = Vault {
        st,
        rotate_days,
        reveal,
        idle,
        idle_text,
        notes,
        live,
        store_line,
        left,
        sel: 0,
        filter: Vec::new(),
        msg: Vec::new(),
        overdue: Vec::new(),
        rows: Vec::new(),
    };
    loop {
        os::reap();
        v.load();
        v.draw();
        let key = if v.st.age_id.is_some() {
            let (k, end) = tty::keys(1, Some(Duration::from_secs(v.idle)))?;
            if matches!(end, End::Timeout | End::Eof) {
                if k.is_empty() {
                    let why = format!("{} s idle", v.idle_text);
                    v.lock(Some(&why));
                }
                continue;
            }
            k
        } else {
            let (k, end) = tty::keys(1, None)?;
            if end == End::Eof {
                break;
            }
            k
        };
        let cur = v.cur();
        match key.as_slice() {
            [ESC] => {
                let (rest, _) = tty::keys(2, Some(Duration::from_secs(1)))?;
                match rest.as_slice() {
                    b"[A" | b"OA" => {
                        if v.sel > 0 {
                            v.sel -= 1
                        }
                    }
                    b"[B" | b"OB" => v.sel += 1,
                    _ => {}
                }
            }
            b"k" => {
                if v.sel > 0 {
                    v.sel -= 1
                }
            }
            b"j" => v.sel += 1,
            b"" => {
                v.act(|st, _| {
                    let name = need_cur(&cur)?;
                    cmd::cmd_copy(&[name.into_bytes()], st)
                })?
            }
            b"a" => v.act(|st, _| va_add(st))?,
            b"r" => v.act(|st, v| va_rotate(st, v, &cur))?,
            b"t" => v.act(|st, v| {
                let p = format!(
                    "live test for {} (a command; it gets the value on stdin, exit 0 = it works; never put a key in it; empty removes it): ",
                    cur.as_deref().unwrap_or("")
                );
                va_line(st, &v.live, &cur, p, "live test")
            })?,
            b"n" => v.act(|st, v| {
                let p = format!("note for {} (not encrypted; never a secret; empty removes it): ", cur.as_deref().unwrap_or(""));
                va_line(st, &v.notes, &cur, p, "note")
            })?,
            b"d" => v.act(|st, _| {
                let name = need_cur(&cur)?;
                cmd::cmd_forget(&[name.into_bytes()], st)
            })?,
            b"v" => {
                // ^Z would stop the vault with the value on screen, so TSTP is ignored for the reveal's duration
                let _no_stop = os::NoStop::new();
                v.act(|st, v| va_reveal(st, v, &cur))?
            }
            b"/" => v.search()?,
            b"l" => v.lock(None),
            b"u" => v.unlock()?,
            b"q" => break,
            _ => v.msg.clear(),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_is_pythons_token_urlsafe() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff, 0xbf]), "-_-_");
        let g = generate().ok().unwrap();
        assert_eq!(g.len(), 43);
        assert!(g.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-' || *c == b'_'));
    }
    #[test]
    fn numbers_from_meta_are_plain_decimals() {
        assert_eq!(is_num(b"1700000000"), Some(1700000000));
        for bad in [&b""[..], b"0", b"08", b"010", b"-1", b"abc", b"1234567890123", b"N_[$(x)]"] {
            assert_eq!(is_num(bad), None);
        }
    }
    #[test]
    fn clean_drops_control_characters() {
        assert_eq!(v_clean(b"a\x1b[31mb\x07\n\x7fc"), b"a[31mbc");
        assert_eq!(v_clean_lines(b"a\x07\nb\t"), b"a\nb");
    }
}
