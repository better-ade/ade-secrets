//! The store (chosen explicitly, never switched silently) and its folders, and every value's way in and out:
//! `security`, `pass` or `age`, each run as the script runs it, with the value on stdin; or `op` (the 1password
//! store, story S10), each call with a deadline.

use crate::exit::{say, Exit, Res};
use crate::meta;
use crate::op::{self, Op};
use crate::os;
use crate::run::{self, tool};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

pub const SVC: &str = "ade-secrets"; // the Keychain service and the pass folder

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Keychain,
    Pass,
    Age,
    OnePassword,
}

pub const KINDS: [Kind; 4] = [Kind::Keychain, Kind::Pass, Kind::Age, Kind::OnePassword];
/// The stores, as the messages list them.
pub const KIND_LIST: &str = "keychain|pass|age|1password";

impl Kind {
    pub fn parse(s: &[u8]) -> Option<Kind> {
        match s {
            b"keychain" => Some(Kind::Keychain),
            b"pass" => Some(Kind::Pass),
            b"age" => Some(Kind::Age),
            b"1password" => Some(Kind::OnePassword),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Kind::Keychain => "keychain",
            Kind::Pass => "pass",
            Kind::Age => "age",
            Kind::OnePassword => "1password",
        }
    }
}

impl std::fmt::Display for Kind {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// `$A/b` as the shell joins it (no path clean-up), so messages name the paths the script names
pub fn join(a: &Path, b: &str) -> PathBuf {
    let mut s = a.as_os_str().to_owned();
    s.push("/");
    s.push(b);
    PathBuf::from(s)
}

pub fn show(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The store's folder (ADE_SECRETS_HOME, or ~/.ade-secrets) and the files in it.
#[derive(Clone)]
pub struct Home {
    pub dir: PathBuf,
    pub meta: PathBuf,
    pub age_dir: PathBuf,
}

impl Home {
    pub fn from_env() -> Home {
        let dir = match std::env::var_os("ADE_SECRETS_HOME") {
            Some(d) if !d.is_empty() => PathBuf::from(d),
            _ => join(Path::new(&std::env::var_os("HOME").unwrap_or_default()), ".ade-secrets"),
        };
        Home { meta: join(&dir, "meta"), age_dir: join(&dir, "age"), dir }
    }
}

// dir_mode: `stat -c %a` on Linux (with the set-id and sticky bits), `stat -f %Lp` on macOS (without them)
#[cfg(target_os = "linux")]
const MODE_BITS: u32 = 0o7777;
#[cfg(not(target_os = "linux"))]
const MODE_BITS: u32 = 0o777;

/// private_dir: a real folder (not a symlink), the user's own, mode 700; never repaired
pub fn private_dir(d: &Path, create: bool) -> Res {
    let ds = show(d);
    if fs::symlink_metadata(d).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(Exit::failed(format!("{ds} is a symlink; refused (the store folders must be real folders)")));
    }
    if fs::metadata(d).is_err() {
        if !create {
            return Ok(());
        }
        if fs::DirBuilder::new().mode(0o700).create(d).is_err() {
            return Err(Exit::failed(format!("cannot create {ds}")));
        }
    }
    let m = fs::metadata(d).map_err(|_| Exit::failed(format!("{ds} is not a folder; refused")))?;
    if !m.is_dir() {
        return Err(Exit::failed(format!("{ds} is not a folder; refused")));
    }
    if m.uid() != os::euid() {
        return Err(Exit::failed(format!("{ds} is not owned by you; refused")));
    }
    if format!("{:o}", m.mode() & MODE_BITS) != "700" {
        return Err(Exit::failed(format!("{ds} must be mode 700 (only you); refused: chmod 700 '{ds}' if it is yours")));
    }
    Ok(())
}

/// private_meta: meta holds the helper allow-list, so it is a real file, the user's own, writable by no one else
pub fn private_meta(meta: &Path) -> Res {
    let ms = show(meta);
    if fs::symlink_metadata(meta).map(|m| m.file_type().is_symlink()).unwrap_or(false) {
        return Err(Exit::failed(format!("{ms} is a symlink; refused (it holds the helper allow-list)")));
    }
    let Ok(m) = fs::metadata(meta) else { return Ok(()) };
    if !m.is_file() {
        return Err(Exit::failed(format!("{ms} is not a file; refused")));
    }
    if m.uid() != os::euid() {
        return Err(Exit::failed(format!("{ms} is not owned by you; refused (it holds the helper allow-list)")));
    }
    let mode = m.mode() & MODE_BITS;
    if mode & 0o022 != 0 {
        return Err(Exit::failed(format!(
            "{ms} is writable by others (mode {mode:o}); refused (it holds the helper allow-list): chmod 600 '{ms}' and check its entries with ade-secrets list"
        )));
    }
    Ok(())
}

pub fn ensure_home(h: &Home) -> Res {
    private_dir(&h.dir, true)?;
    private_meta(&h.meta)
}

/// read_recorded: the store named in HOME/store, if there is one
pub fn read_recorded(h: &Home) -> Res<Option<Kind>> {
    let f = join(&h.dir, "store");
    if !f.is_file() {
        return Ok(None);
    }
    let mut s = fs::read(&f).unwrap_or_default();
    s.retain(|&c| c != 0);
    while s.last() == Some(&b'\n') {
        s.pop();
    }
    match Kind::parse(&s) {
        Some(k) => Ok(Some(k)),
        None => Err(Exit::failed(format!(
            "{}/store names no known store; fix it with: ade-secrets store {KIND_LIST}",
            show(&h.dir)
        ))),
    }
}

/// `command -v`: an executable file of that name on PATH
pub fn on_path(t: &str) -> bool {
    let path = std::env::var_os("PATH");
    path_dirs(path.as_deref()).into_iter().any(|d| os::executable(&join(Path::new(OsStr::from_bytes(d)), t)))
}

/// The folders on_path looks in: PATH's entries (an empty one is the current folder); with PATH unset, the folders a
/// tool is then run from (libc's default, /usr/bin:/bin), never the current folder.
fn path_dirs(path: Option<&OsStr>) -> Vec<&[u8]> {
    match path {
        Some(p) => p.as_bytes().split(|&c| c == b':').map(|d| if d.is_empty() { &b"."[..] } else { d }).collect(),
        None => vec![&b"/usr/bin"[..], b"/bin"],
    }
}

pub fn need_tools(k: Kind) -> Res {
    let need: &[&str] = match k {
        Kind::Keychain => &["security"],
        Kind::Pass => &["pass"],
        Kind::Age => &["age", "age-keygen"],
        Kind::OnePassword => &["op"],
    };
    for t in need {
        if !on_path(t) {
            return Err(Exit::failed(format!("the {k} store needs the {t} command; it is not switched to another store")));
        }
    }
    Ok(())
}

/// `q`: a word for `security -i`, in double quotes with \ and " escaped
fn q(out: &mut Vec<u8>, s: &[u8]) {
    out.push(b'"');
    for &c in s {
        if c == b'\\' || c == b'"' {
            out.push(b'\\');
        }
        out.push(c);
    }
    out.push(b'"');
}

/// The store in use, and (age only) the identity, decrypted for one command or held by the vault.
#[derive(Clone)]
pub struct Store {
    pub home: Home,
    pub kind: Kind,
    pub recorded: Option<Kind>,
    pub age_id: Option<Zeroizing<Vec<u8>>>,
    pub age_r: Option<OsString>,
    /// the 1password store's vault and deadline
    pub op: Option<Op>,
}

/// pick_store: ADE_SECRETS_STORE for the first set (then recorded), else the recorded store; never a guess
pub fn pick_store(home: &Home, quiet: bool) -> Res<Store> {
    let recorded = read_recorded(home)?;
    let want = std::env::var_os("ADE_SECRETS_STORE").filter(|w| !w.is_empty());
    let kind = match want {
        Some(w) => {
            let Some(k) = Kind::parse(w.as_bytes()) else {
                return Err(Exit::usage(format!("unknown store (ADE_SECRETS_STORE={KIND_LIST})")));
            };
            if let Some(r) = recorded.filter(|r| *r != k) {
                return Err(Exit::usage(format!(
                    "ADE_SECRETS_STORE={k} but the recorded store is {r}; nothing is switched silently: to switch, run ade-secrets store {k}"
                )));
            }
            k
        }
        None => recorded.ok_or_else(|| {
            Exit::usage(format!("choose a store first: ADE_SECRETS_STORE={KIND_LIST} for the first set, or ade-secrets store <name> (it is never guessed)"))
        })?,
    };
    need_tools(kind)?;
    if kind == Kind::Age {
        private_dir(&home.age_dir, false)?;
        private_dir(&join(&home.age_dir, "entries"), false)?;
    }
    let op = if kind == Kind::OnePassword { Some(op::config(&home.dir)?) } else { None };
    let st = Store { home: home.clone(), kind, recorded, age_id: None, age_r: None, op };
    if !quiet {
        for m in st.left() {
            say(&m);
        }
    }
    Ok(st)
}

impl Store {
    pub fn meta_line(&self, name: &[u8]) -> Option<meta::Line> {
        meta::line(&self.home.meta, name, self.kind.name())
    }

    /// record_store: written once, when no store is recorded yet; the 1password store's vault with it
    pub fn record(&mut self) {
        if self.recorded.is_none() {
            let _ = fs::write(join(&self.home.dir, "store"), format!("{}\n", self.kind));
            self.recorded = Some(self.kind);
        }
        if let Some(op) = &self.op {
            if !join(&self.home.dir, "op-vault").is_file() {
                op::record_vault(&self.home.dir, &op.vault);
            }
        }
    }

    /// report_left: the entries kept in the other stores
    pub fn left(&self) -> Vec<String> {
        if !self.home.meta.is_file() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for s in KINDS.iter().filter(|s| **s != self.kind) {
            let names = meta::names(&self.home.meta, s.name());
            let joined = String::from_utf8_lossy(&names.join(&b' ')).into_owned();
            if joined.is_empty() {
                continue;
            }
            let n = names.len();
            out.push(format!(
                "{n} {} left in {s}: {joined} (ade-secrets store {s} reaches them)",
                if n == 1 { "entry" } else { "entries" }
            ));
        }
        out
    }

    /// known: an entry of this store, or a pointer to the store that has it
    pub fn known(&self, name: &str) -> Res {
        if self.meta_line(name.as_bytes()).is_some() {
            return Ok(());
        }
        for s in KINDS {
            if meta::line(&self.home.meta, name.as_bytes(), s.name()).is_some() {
                return Err(Exit::failed(format!("{name} is in the {s} store, not {}; ade-secrets store {s} reaches it", self.kind)));
            }
        }
        Err(Exit::failed(format!("no entry named {name} in the {} store", self.kind)))
    }

    fn entry(&self, name: &str) -> PathBuf {
        join(&join(&self.home.age_dir, "entries"), &format!("{name}.age"))
    }

    pub fn identity_file(&self) -> PathBuf {
        join(&self.home.age_dir, "identity.age")
    }

    /// The age identity with a newline, for age's `-i /dev/stdin` and `age-keygen -y`.
    fn id_line(&self) -> Zeroizing<Vec<u8>> {
        let id = self.age_id.as_deref().map_or(&b""[..], |v| v.as_slice());
        let mut v = Zeroizing::new(Vec::with_capacity(id.len() + 1));
        v.extend_from_slice(id);
        v.push(b'\n');
        v
    }

    /// get_value: the value, newlines trimmed as `$(...)` trims them, in a buffer wiped on drop
    pub fn get_value(&self, name: &str) -> Result<Zeroizing<Vec<u8>>, Exit> {
        let (ok, v) = match self.kind {
            Kind::Keychain => run::capture(tool("security", ["find-generic-password", "-s", SVC, "-a", name, "-w"]), None)?,
            Kind::Pass => run::capture(tool("pass", [OsStr::new("show"), OsStr::new(&format!("{SVC}/{name}"))]), None)?,
            Kind::Age => {
                let f = self.entry(name);
                let id = self.id_line();
                run::capture(tool("age", [OsStr::new("-d"), OsStr::new("-i"), OsStr::new("/dev/stdin"), f.as_os_str()]), Some(&id))?
            }
            Kind::OnePassword => return self.op_read(name),
        };
        if ok {
            Ok(v)
        } else {
            Err(Exit::failed(format!("could not read {name}")))
        }
    }

    pub fn value_present(&self, name: &str) -> Res<bool> {
        match self.kind {
            Kind::Keychain => run::run(tool("security", ["find-generic-password", "-s", SVC, "-a", name]), None),
            Kind::Pass => run::run(tool("pass", ["show", &format!("{SVC}/{name}")]), None),
            Kind::Age => Ok(self.entry(name).is_file()),
            Kind::OnePassword => {
                self.op_check()?;
                Ok(self.op_item(name)?.is_some())
            }
        }
    }

    pub fn del_value(&self, name: &str) -> Res {
        match self.kind {
            Kind::Keychain => run::run(tool("security", ["delete-generic-password", "-s", SVC, "-a", name]), None)?,
            Kind::Pass => run::run(tool("pass", ["rm", "-f", &format!("{SVC}/{name}")]), None)?,
            Kind::Age => {
                let _ = fs::remove_file(self.entry(name));
                true
            }
            Kind::OnePassword => true, // never deleted in 1Password: forget drops the record only
        };
        Ok(())
    }

    /// kc_mdat: the Keychain item's modification time (attributes only: no value is read, so no dialog)
    fn kc_mdat(&self, name: &str) -> Res<Option<String>> {
        let (_, out) = run::text(tool("security", ["find-generic-password", "-s", SVC, "-a", name]), None)?;
        Ok(out.lines().find_map(mdat))
    }

    /// kc_add: a new item holding the value, on security's stdin, so the value is never a process argument
    fn kc_add(&self, name: &str, helper: bool, val: &[u8]) -> Res<bool> {
        let trust: &[u8] = if helper { b"/usr/bin/security" } else { b"\"\"" };
        let mut line = Zeroizing::new(Vec::with_capacity(val.len() * 2 + name.len() * 2 + 96));
        line.extend_from_slice(b"add-generic-password -s ");
        q(&mut line, SVC.as_bytes());
        line.extend_from_slice(b" -a ");
        q(&mut line, name.as_bytes());
        line.extend_from_slice(b" -T ");
        line.extend_from_slice(trust);
        line.extend_from_slice(b" -w ");
        q(&mut line, val);
        line.push(b'\n');
        run::run(tool("security", ["-i"]), Some(&line))?;
        Ok(self.kc_mdat(name)?.is_some())
    }

    /// put_value: true when the store holds the new value. `recreate`: a Keychain item is deleted and added again,
    /// so its trusted list is the one `helper` needs (put back as it was if the add fails).
    pub fn put_value(&self, name: &str, val: &[u8], helper: bool, recreate: bool, old_helper: bool) -> Res<bool> {
        match self.kind {
            Kind::Keychain => {
                let before = self.kc_mdat(name)?;
                match before {
                    Some(_) if recreate => {
                        let old = match self.get_value(name) {
                            Ok(v) => v,
                            Err(e) if e.whole => return Err(e),
                            Err(_) => return Ok(false),
                        };
                        if old.is_empty() {
                            return Ok(false);
                        }
                        self.del_value(name)?;
                        let mut ok = false;
                        if self.kc_mdat(name)?.is_none() {
                            ok = self.kc_add(name, helper, val)?;
                        }
                        if !ok && self.kc_mdat(name)?.is_none() {
                            if !self.kc_add(name, old_helper, &old)? {
                                return Err(Exit::failed(format!(
                                    "could not store {name}, and could not put its old value back: the entry is gone; set it again"
                                )));
                            }
                            return Err(Exit::failed(format!(
                                "could not store {name} in the {} store; kept its old value and access list",
                                self.kind
                            )));
                        }
                        Ok(ok)
                    }
                    None => self.kc_add(name, helper, val),
                    Some(before) => {
                        while utc_stamp() == before {
                            std::thread::sleep(Duration::from_millis(200)); // so a change shows in mdat
                        }
                        let mut line = Zeroizing::new(Vec::with_capacity(val.len() * 2 + name.len() * 2 + 64));
                        line.extend_from_slice(b"add-generic-password -U -s ");
                        q(&mut line, SVC.as_bytes());
                        line.extend_from_slice(b" -a ");
                        q(&mut line, name.as_bytes());
                        line.extend_from_slice(b" -w ");
                        q(&mut line, val);
                        line.push(b'\n');
                        run::run(tool("security", ["-i"]), Some(&line))?;
                        let after = self.kc_mdat(name)?;
                        Ok(after.is_some_and(|a| a != before))
                    }
                }
            }
            Kind::Pass => {
                let mut v = Zeroizing::new(Vec::with_capacity(val.len() + 1));
                v.extend_from_slice(val);
                v.push(b'\n');
                run::run(tool("pass", ["insert", "-m", "-f", &format!("{SVC}/{name}")]), Some(&v))
            }
            Kind::Age => {
                let f = self.entry(name);
                let mut tmp = f.as_os_str().to_owned();
                tmp.push(format!(".tmp.{}", std::process::id()));
                let r = self.age_r.clone().unwrap_or_default();
                let mut c = tool("age", [OsStr::new("-r"), &r, OsStr::new("-o"), &tmp]);
                c.stdout(std::process::Stdio::inherit());
                // stored only when the encrypted file is in place: a failed age or a failed rename leaves no temp file
                if run::run(c, Some(val))? && fs::rename(&tmp, &f).is_ok() {
                    Ok(true)
                } else {
                    let _ = fs::remove_file(&tmp);
                    Ok(false)
                }
            }
            Kind::OnePassword => self.op_put(name, val),
        }
    }

    // ------------------------------------------------------------ the 1password store (story S10)

    fn op_cfg(&self) -> Res<&Op> {
        self.op.as_ref().ok_or_else(|| Exit::usage("name a vault: ADE_SECRETS_OP_VAULT=<name>"))
    }

    /// One `op` call with the deadline: its status and stdout. Past the deadline `op` is killed and the command ends
    /// with exit 5. `op`'s stderr is read for nothing and never shown.
    fn op_run(&self, args: &[&str], input: Option<&[u8]>) -> Res<(bool, Zeroizing<Vec<u8>>)> {
        let secs = self.op_cfg()?.secs;
        let deadline = Instant::now() + Duration::from_secs(secs);
        match run::capture_until(tool("op", args), input, deadline)? {
            Some(r) => Ok(r),
            None => Err(Exit::locked(format!("1Password did not answer in {secs} s (approve the prompt in the app)"))),
        }
    }

    /// The one check a command makes before it reads or writes: `op vault list` answers (the app is unlocked and
    /// this terminal approved) and lists the vault, by name or id.
    fn op_check(&self) -> Res {
        let vault = &self.op_cfg()?.vault;
        let (ok, out) = self.op_run(&["vault", "list", "--format", "json"], None)?;
        if !ok {
            return Err(Exit::locked("1Password is locked or not signed in: unlock the app, approve the prompt, run again"));
        }
        let listed = op::objects(&out, &["name", "id"])
            .unwrap_or_default()
            .iter()
            .any(|o| o.iter().any(|(_, v)| v == vault));
        if listed {
            Ok(())
        } else {
            Err(Exit::failed(format!("no vault named {vault} (ADE_SECRETS_OP_VAULT)")))
        }
    }

    /// The id of the item `ade-secrets.<name>` in the vault, from `op item list` (titles and ids only, no value).
    fn op_item(&self, name: &str) -> Res<Option<String>> {
        let vault = &self.op_cfg()?.vault;
        let (ok, out) = self.op_run(&["item", "list", "--vault", vault, "--format", "json"], None)?;
        if !ok {
            return Err(Exit::locked("1Password is locked or not signed in: unlock the app, approve the prompt, run again"));
        }
        let title = op::title(name);
        let items = op::objects(&out, &["title", "id"]).unwrap_or_default();
        Ok(items.into_iter().find_map(|o| {
            let is_it = o.iter().any(|(k, v)| k == "title" && *v == title);
            let id = o.into_iter().find_map(|(k, v)| (k == "id").then_some(v));
            if is_it {
                id.or_else(|| Some(title.clone()))
            } else {
                None
            }
        }))
    }

    fn no_item(&self, name: &str) -> Exit {
        let vault = self.op.as_ref().map_or("", |o| o.vault.as_str());
        Exit::failed(format!("no item {} in vault {vault}", op::title(name)))
    }

    /// `op read op://<vault>/ade-secrets.<name>/password`; when it fails, the item list tells a missing item apart.
    fn op_read(&self, name: &str) -> Result<Zeroizing<Vec<u8>>, Exit> {
        self.op_check()?;
        let reference = op::reference(&self.op_cfg()?.vault, name);
        let (ok, v) = self.op_run(&["read", &reference], None)?;
        if ok {
            return Ok(v);
        }
        drop(v);
        if self.op_item(name)?.is_none() {
            return Err(self.no_item(name));
        }
        Err(Exit::failed(format!("could not read {name}")))
    }

    /// The value as a JSON item template on `op`'s stdin (never in argv): `op item edit` when the item is there,
    /// else `op item create -`.
    fn op_put(&self, name: &str, val: &[u8]) -> Res<bool> {
        let Some(t) = op::template(name, val) else {
            return Err(Exit::failed("the 1password store keeps text (UTF-8) values only; nothing stored"));
        };
        self.op_check()?;
        let vault = self.op_cfg()?.vault.clone();
        let ok = match self.op_item(name)? {
            Some(id) => self.op_run(&["item", "edit", &id, "--vault", &vault], Some(&t))?.0,
            None => self.op_run(&["item", "create", "--vault", &vault, "-"], Some(&t))?.0,
        };
        drop(t);
        Ok(ok)
    }

    /// age_open: the identity, decrypted with the passphrase (age asks on the terminal), in memory only
    pub fn age_open(&mut self) -> Res {
        let idf = self.identity_file();
        if !idf.is_file() {
            return Err(Exit::locked("the age store is not created yet: run ade-secrets unlock"));
        }
        let mut c = tool("age", [OsStr::new("-d"), idf.as_os_str()]);
        c.stderr(run::shown());
        let (ok, id) = run::capture(c, None)?;
        if !ok || id.is_empty() {
            return Err(Exit::locked("wrong passphrase; the age store stays locked"));
        }
        self.age_id = Some(id);
        let r = self.recipient()?;
        match r {
            Some(r) => {
                self.age_r = Some(r);
                Ok(())
            }
            None => {
                self.forget_identity();
                Err(Exit::failed("the age identity gives no recipient"))
            }
        }
    }

    /// The recipient, derived from the identity (`age-keygen -y`, first line), never read from a file.
    pub fn recipient(&self) -> Res<Option<OsString>> {
        let id = self.id_line();
        let (_, out) = run::capture(tool("age-keygen", ["-y"]), Some(&id))?;
        let first = out.split(|&c| c == b'\n').next().unwrap_or(b"");
        Ok((!first.is_empty()).then(|| OsString::from_vec(first.to_vec())))
    }

    /// need_open: the age identity, from the vault's memory or the passphrase
    pub fn need_open(&mut self) -> Res {
        if self.kind == Kind::Age && self.age_id.is_none() {
            self.age_open()?;
        }
        Ok(())
    }

    pub fn forget_identity(&mut self) {
        self.age_id = None;
        self.age_r = None;
    }
}

/// The 14-digit time in a `"mdat"<timedate>=0x...  "20261207120000Z\000"` line (the last such field in the line).
fn mdat(line: &str) -> Option<String> {
    const KEY: &str = "\"mdat\"<timedate>=";
    let mut starts: Vec<usize> = line.match_indices(KEY).map(|(i, _)| i).collect();
    starts.reverse();
    starts.into_iter().find_map(|i| {
        let rest = &line[i + KEY.len()..];
        let q = rest.find('"')?;
        let t = rest.get(q + 1..q + 16)?;
        (t.as_bytes()[..14].iter().all(u8::is_ascii_digit) && t.ends_with('Z')).then(|| t.to_string())
    })
}

/// `date -u +%Y%m%d%H%M%SZ`
fn utc_stamp() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
    let (days, rem) = (secs.div_euclid(86400), secs.rem_euclid(86400));
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unset_path_is_where_a_tool_is_run_from_never_the_current_folder() {
        // with PATH unset, a tool is run from libc's default (/usr/bin:/bin), so that is where it is looked for
        assert_eq!(path_dirs(None), vec![&b"/usr/bin"[..], b"/bin"]);
        // a set PATH is searched as given; an empty entry is the current folder
        assert_eq!(path_dirs(Some(OsStr::new("/a::/b:"))), vec![&b"/a"[..], b".", b"/b", b"."]);
    }

    #[test]
    fn mdat_reads_the_keychain_time() {
        let l = r#"    "mdat"<timedate>=0x32303236313230373132303030305A00  "20261207120000Z\000""#;
        assert_eq!(mdat(l).as_deref(), Some("20261207120000Z"));
        assert_eq!(mdat(r#"    "mdat"<timedate>=<NULL>"#), None);
    }
    #[test]
    fn utc_stamp_is_date_u() {
        let date = || {
            let out = std::process::Command::new("date").args(["-u", "+%Y%m%d%H%M%SZ"]).output().unwrap();
            String::from_utf8(out.stdout).unwrap().trim().to_string()
        };
        let (before, mine, after) = (date(), utc_stamp(), date());
        assert_eq!(mine.len(), 15);
        assert!(before <= mine && mine <= after, "{before} {mine} {after}");
    }
    #[test]
    fn q_escapes_as_the_script_does() {
        let mut v = Vec::new();
        q(&mut v, br#"a\b"c"#);
        assert_eq!(v, br#""a\\b\"c""#);
    }
}
