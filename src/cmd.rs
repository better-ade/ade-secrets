//! The commands (`bin/ade-secrets` v1, docs/contract.md): the same flags, messages, output and exit codes.

use crate::clip::{self, ClearOnDrop};
use crate::exit::{say, Exit, Res};
use crate::meta;
use crate::op;
use crate::os;
use crate::run::{self, tool};
use crate::sha256::hex_digest;
use crate::store::{self, join, need_tools, read_recorded, Home, Kind, Store, KIND_LIST};
use crate::tty;
use std::fs;
use std::process::Stdio;
use zeroize::{Zeroize, Zeroizing};

pub const USAGE: &str = "usage: ade-secrets <command> (run it in your own terminal)
  list [--names]                          names, kinds, used-by, age; never values
  set <name> [--clipboard] [--kind K] [--used-by U] [--helper|--no-helper]
                                          hidden prompt, or from the clipboard (then cleared)
  copy <name> [--for N]                   to the clipboard, cleared after N s (default 10) if unchanged
  forget <name>                           after typing the name
  store [keychain|pass|age|1password]     show the recorded store, or switch it (the only way it changes)
  lock | unlock | status                  unlock creates the age store; it keeps no session
  vault                                   the full-screen vault: search, add, copy, rotate, notes, delete
  get <name> | helper <name>              for Claude Code's key helper (apiKeyHelper), entries set --helper only
The first store comes from ADE_SECRETS_STORE=keychain|pass|age|1password and is recorded; it is never switched silently.
The 1password store reads with op from the vault ADE_SECRETS_OP_VAULT names (recorded with the store); each op call
may take ADE_SECRETS_OP_TIMEOUT seconds (default 30, 1 to 300).";

pub fn usage() -> Exit {
    Exit::usage(USAGE)
}

/// valid_name: `^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, so a name is never a path or an option
pub fn valid_name(n: &[u8]) -> Res<&str> {
    let ok = !n.is_empty()
        && n.len() <= 64
        && n[0].is_ascii_alphanumeric()
        && n.iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'));
    if ok {
        Ok(std::str::from_utf8(n).unwrap_or_default())
    } else {
        Err(Exit::usage("a name is letters, digits, '.', '_' or '-' (up to 64)"))
    }
}

/// valid_label: `^[A-Za-z0-9._:/@+-]{1,64}$`
pub fn valid_label(l: &[u8]) -> Res {
    if !l.is_empty() && l.len() <= 64 && l.iter().all(|&c| c.is_ascii_alphanumeric() || b"._:/@+-".contains(&c)) {
        Ok(())
    } else {
        Err(Exit::usage("a kind or used-by label is up to 64 letters, digits or ._:/@+-"))
    }
}

pub fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// `printf '%-Ns'`: the bytes, padded with spaces to N (never cut)
pub fn pad(out: &mut Vec<u8>, b: &[u8], n: usize) {
    out.extend_from_slice(b);
    out.extend(std::iter::repeat_n(b' ', n.saturating_sub(b.len())));
}

/// The age column: days, hours, minutes or "now".
pub fn age(d: i64) -> String {
    if d >= 86400 {
        format!("{}d", d / 86400)
    } else if d >= 3600 {
        format!("{}h", d / 3600)
    } else if d >= 60 {
        format!("{}m", d / 60)
    } else {
        "now".to_string()
    }
}

/// awk's number for a field: its leading digits (with a sign), else 0
fn awk_num(f: &[u8]) -> i64 {
    let s = std::str::from_utf8(f).unwrap_or("");
    let s = s.trim_start_matches([' ', '\t']);
    let (neg, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).take(18).collect();
    let n: i64 = digits.parse().unwrap_or(0);
    if neg {
        -n
    } else {
        n
    }
}

// ---------------------------------------------------------------- get (the key helper)

/// The value `get` holds between the store and stdout; wiped when it is dropped, on every path.
pub struct Held(pub Zeroizing<Vec<u8>>);

impl Drop for Held {
    fn drop(&mut self) {
        self.0.as_mut_slice().zeroize();
        #[cfg(test)]
        hook::DROPS.with(|d| d.borrow_mut().push((self.0.len(), self.0.iter().all(|&b| b == 0))));
    }
}

#[cfg(test)]
pub mod hook {
    use std::cell::RefCell;
    thread_local!(pub static DROPS: RefCell<Vec<(usize, bool)>> = const { RefCell::new(Vec::new()) });
    pub fn take() -> Vec<(usize, bool)> {
        DROPS.with(|d| std::mem::take(&mut *d.borrow_mut()))
    }
}

/// serve: `get` after the guard, from the entry's record (`helper`: its helper field is yes; None: no entry) to stdout.
pub fn serve(
    name: &str,
    kind: Kind,
    helper: Option<bool>,
    read: impl FnOnce(&str) -> Result<Zeroizing<Vec<u8>>, Exit>,
    write: impl FnOnce(&[&[u8]]) -> std::io::Result<()>,
) -> Result<(), Exit> {
    let Some(helper) = helper else { return Err(Exit::failed(format!("no entry named {name} in the {kind} store"))) };
    if !helper {
        return Err(Exit::refused(format!(
            "{name} is not enabled for the key helper (in your terminal: ade-secrets set {name} --helper)"
        )));
    }
    if kind == Kind::Age {
        return Err(Exit::locked(
            "the age store asks for its passphrase on every read, so it cannot serve the key helper; keep helper keys in the Keychain or pass",
        ));
    }
    let val = Held(read(name)?);
    if val.0.is_empty() {
        return Err(Exit::failed(format!("could not read {name}")));
    }
    // a failed write ends as the script's does: a message on stderr and exit 0 (its printf is not the last command)
    if write(&[&val.0, b"\n"]).is_err() {
        say(&format!("could not write the value of {name}"));
    }
    Ok(())
}

pub fn cmd_get(args: &[Vec<u8>], st: &Store) -> Res {
    let [name] = args else { return Err(Exit::usage("usage: ade-secrets get <name>")) };
    let name = valid_name(name)?;
    serve(name, st.kind, st.meta_line(name.as_bytes()).map(|l| l.helper()), |n| st.get_value(n), os::write_out)
}

// ---------------------------------------------------------------- list

pub fn cmd_list(args: &[Vec<u8>], st: &Store) -> Res {
    let mut out = Vec::new();
    if args.first().is_some_and(|a| a == b"--names") {
        for n in meta::names(&st.home.meta, st.kind.name()) {
            out.extend_from_slice(&n);
            out.push(b'\n');
        }
        let _ = os::write_out(&[&out]);
        return Ok(());
    }
    if !args.is_empty() {
        return Err(usage());
    }
    pad(&mut out, b"NAME", 24);
    out.push(b' ');
    pad(&mut out, b"KIND", 12);
    out.push(b' ');
    pad(&mut out, b"USED-BY", 16);
    out.push(b' ');
    pad(&mut out, b"AGE", 6);
    out.extend_from_slice(b" HELPER\n");
    let t = now();
    let mut rows: Vec<Vec<u8>> = meta::lines(&st.home.meta)
        .unwrap_or_default()
        .iter()
        .map(|l| meta::Line::parse(l))
        .filter(|l| l.field(2) == st.kind.name().as_bytes())
        .map(|l| {
            let mut r = Vec::new();
            pad(&mut r, l.field(1), 24);
            r.push(b' ');
            pad(&mut r, l.field(3), 12);
            r.push(b' ');
            pad(&mut r, l.field(4), 16);
            r.push(b' ');
            pad(&mut r, age(t - awk_num(l.field(6))).as_bytes(), 6);
            r.push(b' ');
            r.extend_from_slice(if l.helper() { b"yes" } else { b"-" });
            r
        })
        .collect();
    rows.sort();
    for r in rows {
        out.extend_from_slice(&r);
        out.push(b'\n');
    }
    let _ = os::write_out(&[&out]);
    Ok(())
}

// ---------------------------------------------------------------- set

/// A value is one line.
fn one_line(v: &[u8]) -> bool {
    !v.iter().any(|&c| c == b'\n' || c == b'\r')
}

pub fn cmd_set(args: &[Vec<u8>], st: &mut Store) -> Res {
    let Some((name, rest)) = args.split_first() else { return Err(usage()) };
    let name = valid_name(name)?.to_string();
    let mut from_clip = false;
    let mut kind: Option<&[u8]> = None;
    let mut used: Option<&[u8]> = None;
    let mut helper: Option<&[u8]> = None;
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_slice() {
            b"--clipboard" => from_clip = true,
            b"--kind" | b"--used-by" => {
                let Some(v) = rest.get(i + 1) else { return Err(usage()) };
                valid_label(v)?;
                if rest[i] == b"--kind" {
                    kind = Some(v);
                } else {
                    used = Some(v);
                }
                i += 1;
            }
            b"--helper" => helper = Some(b"yes"),
            b"--no-helper" => helper = Some(b"no"),
            _ => return Err(usage()),
        }
        i += 1;
    }
    // pass and age keep a file per name and macOS paths ignore case: names that differ only in case are one name
    if let Some(other) = meta::same_but_case(&st.home.meta, name.as_bytes(), st.kind.name()) {
        let other = String::from_utf8_lossy(&other);
        return Err(Exit::usage(format!("{name} differs from the entry {other} only in case; refused (use {other})")));
    }
    let old = st.meta_line(name.as_bytes());
    let mut recreate = true; // an item with no record of ours: re-created with the trusted list this entry needs
    if let Some(o) = &old {
        let h = helper.unwrap_or(o.field(7));
        recreate = h != o.field(7);
        helper = Some(h);
    }
    let helper = helper == Some(&b"yes"[..]);
    let old_helper = old.as_ref().is_some_and(|o| o.helper());
    let mut _guards = None;
    let clip = if from_clip {
        let c = clip::need()?;
        // the user put a key on the clipboard for this: it is cleared however this ends
        _guards = Some((ClearOnDrop::new(c), os::Catch::new()));
        Some(c)
    } else {
        None
    };
    st.need_open()?;
    let cleared = if clip.is_some() { "; the clipboard is cleared" } else { "" };
    let val = match clip {
        Some(c) => {
            let v = c.get()?;
            if v.is_empty() {
                return Err(Exit::failed("the clipboard is empty; nothing stored"));
            }
            v
        }
        None => {
            let Some(v) = tty::read_hidden(&format!("value for {name} (hidden): "))? else {
                return Err(Exit::failed("no value read; nothing stored"));
            };
            if v.is_empty() {
                return Err(Exit::failed("empty; nothing stored"));
            }
            v
        }
    };
    if !one_line(&val) {
        return Err(Exit::failed(format!("a value is one line; nothing stored{cleared}")));
    }
    if !st.put_value(&name, &val, helper, recreate, old_helper)? {
        let why = if st.kind == Kind::OnePassword { "op could not save the item" } else { "refused in the macOS dialog, or the store failed" };
        return Err(Exit::failed(format!("could not store {name} in the {} store ({why})", st.kind)));
    }
    drop(val);
    st.forget_identity();
    let t = now().to_string();
    let yn: &[u8] = if helper { b"yes" } else { b"no" };
    let s = st.kind.name().as_bytes();
    match &old {
        Some(o) => {
            let k = kind.unwrap_or(o.field(3));
            let u = used.unwrap_or(o.field(4));
            meta::put(&st.home.meta, [name.as_bytes(), s, k, u, o.field(5), t.as_bytes(), yn]);
        }
        None => {
            let k = kind.unwrap_or(b"secret");
            let u = used.unwrap_or(b"-");
            meta::put(&st.home.meta, [name.as_bytes(), s, k, u, t.as_bytes(), t.as_bytes(), yn]);
        }
    }
    st.record();
    say(&format!("stored {name} in the {} store{cleared}", st.kind));
    Ok(())
}

// ---------------------------------------------------------------- copy

pub fn cmd_copy(args: &[Vec<u8>], st: &mut Store) -> Res {
    let Some((name, rest)) = args.split_first() else { return Err(usage()) };
    let name = valid_name(name)?.to_string();
    let mut secs: &[u8] = b"10";
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_slice() {
            b"--for" => {
                let Some(v) = rest.get(i + 1) else { return Err(usage()) };
                secs = v;
                i += 1;
            }
            _ => return Err(usage()),
        }
        i += 1;
    }
    let bad = || Exit::usage("--for takes seconds, 1 to 3600");
    if secs.is_empty() || !secs.iter().all(u8::is_ascii_digit) {
        return Err(bad());
    }
    let n: u64 = std::str::from_utf8(secs).ok().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    if !(1..=3600).contains(&n) {
        return Err(bad());
    }
    let secs = String::from_utf8_lossy(secs).into_owned();
    st.known(&name)?;
    let clip = clip::need()?;
    st.need_open()?;
    let kind = st.kind;
    let unread = || Exit::failed(format!("could not read {name} from the {kind} store"));
    let val = match st.get_value(&name) {
        Ok(v) => v,
        Err(e) if e.whole || kind == Kind::OnePassword => return Err(e), // 1password: locked (5), no item, ...
        Err(_) => return Err(unread()),
    };
    st.forget_identity();
    if val.is_empty() {
        return Err(unread());
    }
    if !clip.put(&val)? {
        return Err(Exit::failed("could not reach the clipboard"));
    }
    let h = hex_digest(&val);
    drop(val);
    clip::start_clearer(clip, h, n)?;
    say(&format!("copied {name} to the clipboard; it clears in {secs} s unless you copy something else"));
    Ok(())
}

// ---------------------------------------------------------------- forget

pub fn cmd_forget(args: &[Vec<u8>], st: &Store) -> Res {
    let [name] = args else { return Err(usage()) };
    let name = valid_name(name)?;
    st.known(name)?;
    let typed = tty::read_line(format!("forget {name} from the {} store? type the name to confirm: ", st.kind).as_bytes())?
        .unwrap_or_default();
    if typed != name.as_bytes() {
        return Err(Exit::failed("not confirmed; nothing removed"));
    }
    let keep = st.kind == Kind::OnePassword; // never deleted in 1Password: the record goes, the item stays
    if !keep {
        st.del_value(name)?;
        if st.value_present(name)? {
            return Err(Exit::failed(format!("could not remove {name} from the {} store", st.kind)));
        }
    }
    meta::del(&st.home.meta, name.as_bytes(), st.kind.name());
    for d in ["notes", "tests"] {
        let _ = fs::remove_file(join(&join(&join(&st.home.dir, d), st.kind.name()), name));
    }
    if keep {
        say(&format!("forgot {name} here; its item stays in 1Password (delete it there)"));
    } else {
        say(&format!("forgot {name}"));
    }
    Ok(())
}

// ---------------------------------------------------------------- store

pub fn cmd_store(args: &[Vec<u8>], home: &Home) -> Res {
    if args.len() > 1 {
        return Err(usage());
    }
    let recorded = read_recorded(home)?;
    let at = |kind: Kind, recorded: Option<Kind>| Store { home: home.clone(), kind, recorded, age_id: None, age_r: None, op: None };
    let Some(want) = args.first() else {
        let Some(r) = recorded else {
            return Err(Exit::usage(
                format!("no store is recorded yet: ade-secrets store {KIND_LIST} (or ADE_SECRETS_STORE for the first set)"),
            ));
        };
        let _ = os::write_out(&[format!("store: {r} (recorded)\n").as_bytes()]);
        for m in at(r, recorded).left() {
            say(&m);
        }
        return Ok(());
    };
    let Some(k) = Kind::parse(want) else { return Err(Exit::usage(format!("unknown store: ade-secrets store {KIND_LIST}"))) };
    need_tools(k)?;
    // 1password: the vault is settled before anything is written (ADE_SECRETS_OP_VAULT, else the recorded one)
    let vault = if k == Kind::OnePassword { Some(op::vault_for_store(&home.dir)?) } else { None };
    if recorded == Some(k) {
        say(&format!("the store is already {k}"));
    } else {
        let _ = fs::write(join(&home.dir, "store"), format!("{k}\n"));
        match recorded {
            Some(r) => say(&format!("switched store: {r} -> {k}; nothing was moved")),
            None => say(&format!("store: {k} recorded")),
        }
    }
    match vault {
        Some((v, Some(old))) if v != old => {
            op::record_vault(&home.dir, &v);
            say(&format!("1password vault: {old} -> {v}"));
        }
        Some((v, None)) => {
            op::record_vault(&home.dir, &v);
            say(&format!("1password vault: {v} recorded"));
        }
        _ => {}
    }
    for m in at(k, Some(k)).left() {
        say(&m);
    }
    Ok(())
}

// ---------------------------------------------------------------- unlock, lock, status

pub fn cmd_unlock(st: &mut Store) -> Res {
    if st.kind != Kind::Age {
        say(&format!("the {} store has no session to unlock", st.kind));
        return Ok(());
    }
    store::private_dir(&st.home.age_dir, true)?;
    store::private_dir(&join(&st.home.age_dir, "entries"), true)?;
    let idf = st.identity_file();
    if idf.is_file() {
        st.age_open()?;
        st.forget_identity();
        say("the passphrase is right; the age store keeps no session (set and copy ask for it each time)");
        return Ok(());
    }
    say("a new age store: choose its passphrase");
    let (ok, mut id) = run::capture(tool("age-keygen", [] as [&str; 0]), None)?;
    if !ok {
        return Err(Exit::failed("age-keygen failed"));
    }
    let has_key = id.split(|&c| c == b'\n').any(|l| l.len() > 14 && l.starts_with(b"# public key: "));
    if !has_key {
        return Err(Exit::failed("age-keygen gave no public key"));
    }
    id.push(b'\n');
    let mut tmp = idf.as_os_str().to_owned();
    tmp.push(".tmp");
    let mut c = tool("age", [std::ffi::OsStr::new("-p"), std::ffi::OsStr::new("-o"), &tmp]);
    c.stdout(Stdio::inherit()).stderr(run::shown());
    if !run::run(c, Some(&id))? {
        drop(id);
        let _ = fs::remove_file(&tmp);
        return Err(Exit::failed("the store was not created"));
    }
    drop(id);
    let _ = fs::rename(&tmp, &idf);
    st.record();
    say("created the age store; it keeps no session: set and copy ask for the passphrase each time");
    Ok(())
}

pub fn cmd_lock(st: &Store) -> Res {
    match st.kind {
        Kind::Age => say("the age store keeps no session (each set and copy asks for the passphrase); nothing to lock"),
        k => say(&format!("the {k} store has no session to lock")),
    }
    Ok(())
}

pub fn cmd_status(st: &Store) -> Res {
    let n = meta::names(&st.home.meta, st.kind.name()).len();
    let rec = if st.recorded.is_some() { " (recorded)" } else { " (ADE_SECRETS_STORE, recorded on the first set)" };
    let mut out = format!("store: {}{rec}\nentries: {n}\n", st.kind);
    if let Some(op) = &st.op {
        out.push_str(&format!("1password vault: {} (each op call may take {} s)\n", op.vault, op.secs));
    }
    if st.kind == Kind::Age {
        if st.identity_file().is_file() {
            out.push_str("age store: locked; it keeps no session (set and copy ask for the passphrase)\n");
        } else {
            out.push_str("age store: not created yet (run ade-secrets unlock)\n");
        }
    }
    let _ = os::write_out(&[out.as_bytes()]);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use std::io;

    // zeroized: get_value hands out a wiping buffer, checked at compile time
    type Value = Zeroizing<Vec<u8>>;
    const _: fn(&Store, &str) -> Res<Value> = Store::get_value;

    fn value(s: &[u8]) -> Result<Zeroizing<Vec<u8>>, Exit> {
        Ok(Zeroizing::new(s.to_vec()))
    }
    fn unread(_: &str) -> Result<Zeroizing<Vec<u8>>, Exit> {
        panic!("the value was read")
    }
    fn unwritten(_: &[&[u8]]) -> io::Result<()> {
        panic!("a value was written")
    }
    fn code(r: Result<(), Exit>) -> (u8, String) {
        let e = r.expect_err("an error exit");
        (e.code, e.msg.unwrap_or_default())
    }

    #[test]
    fn success_writes_the_value_once_then_drops_and_wipes_it() {
        hook::take();
        let mut out = Vec::new();
        let r = serve("alpha", Kind::Keychain, Some(true), |_| value(b"fixture-value"), |parts| {
            out = parts.concat();
            Ok(())
        });
        assert!(r.is_ok());
        assert_eq!(out, b"fixture-value\n");
        assert_eq!(hook::take(), vec![(13, true)]);
    }
    #[test]
    fn an_empty_value_exits_1_and_is_dropped_and_wiped() {
        hook::take();
        let r = serve("alpha", Kind::Pass, Some(true), |_| value(b""), unwritten);
        assert_eq!(code(r), (1, "could not read alpha".to_string()));
        assert_eq!(hook::take(), vec![(0, true)]);
    }
    #[test]
    fn a_write_error_exits_0_as_the_script_does_and_the_value_is_dropped_and_wiped() {
        // the script's printf fails, bash says so on stderr, and the last command (VAL="") exits 0
        hook::take();
        let (r, said) = crate::exit::captured(|| {
            serve("alpha", Kind::Keychain, Some(true), |_| value(b"fixture-value"), |_| Err(io::Error::from_raw_os_error(9)))
        });
        assert!(r.is_ok());
        assert_eq!(said, "could not write the value of alpha");
        assert_eq!(hook::take(), vec![(13, true)]);
    }
    #[test]
    fn a_read_error_exits_1_and_holds_no_value() {
        hook::take();
        let r = serve("alpha", Kind::Keychain, Some(true), |n| Err(Exit::failed(format!("could not read {n}"))), unwritten);
        assert_eq!(code(r), (1, "could not read alpha".to_string()));
        assert_eq!(hook::take(), vec![]);
    }
    #[test]
    fn the_exits_before_the_read_never_read_a_value() {
        hook::take();
        assert_eq!(code(serve("alpha", Kind::Keychain, None, unread, unwritten)), (1, "no entry named alpha in the keychain store".to_string()));
        assert_eq!(
            code(serve("alpha", Kind::Pass, Some(false), unread, unwritten)),
            (3, "refused: alpha is not enabled for the key helper (in your terminal: ade-secrets set alpha --helper)".to_string())
        );
        assert_eq!(code(serve("alpha", Kind::Age, Some(true), unread, unwritten)).0, 5);
        assert_eq!(hook::take(), vec![]);
    }
}
