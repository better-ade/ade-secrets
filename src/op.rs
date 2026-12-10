//! The 1password store (story S10): the vault it uses and the deadline of every `op` call, the item template `set`
//! hands to `op` on stdin, and the scan of `op`'s JSON lists. No JSON crate: the template is written here, and a
//! list is read for the string members of its top-level objects only (`title`, `name`, `id`), never a value.

use crate::exit::{Exit, Res};
use crate::store::{join, show};
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use zeroize::Zeroizing;

/// Every item ade-secrets makes is titled `ade-secrets.<name>`, a Password item with its value in the field `password`.
pub const PREFIX: &str = "ade-secrets.";
pub const FIELD: &str = "password";
pub const DEFAULT_SECS: u64 = 30;
const NO_VAULT: &str = "name a vault: ADE_SECRETS_OP_VAULT=<name>";

/// The vault (recorded in `<home>/op-vault`) and the seconds each `op` call may take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Op {
    pub vault: String,
    pub secs: u64,
}

/// A vault name a secret reference can carry (`op://<vault>/...`): letters, digits, spaces, '.', '_' or '-', up to
/// 128, starting with a letter or digit and not ending in a space; so never a path, a reference or an option. A vault
/// whose name has other characters is named by its id.
pub fn valid_vault(v: &[u8]) -> Res<String> {
    let ok = !v.is_empty()
        && v.len() <= 128
        && v[0].is_ascii_alphanumeric()
        && v.last() != Some(&b' ')
        && v.iter().all(|&c| c.is_ascii_alphanumeric() || matches!(c, b' ' | b'.' | b'_' | b'-'));
    if ok {
        Ok(String::from_utf8_lossy(v).into_owned())
    } else {
        Err(Exit::usage(
            "a vault name is letters, digits, spaces, '.', '_' or '-' (up to 128), starting with a letter or digit; name another vault by its id",
        ))
    }
}

/// ADE_SECRETS_OP_TIMEOUT: whole seconds, 1 to 300; unset or empty is 30.
pub fn timeout(v: Option<&OsStr>) -> Res<u64> {
    let Some(v) = v.map(OsStr::as_bytes).filter(|v| !v.is_empty()) else { return Ok(DEFAULT_SECS) };
    let bad = || Exit::usage("ADE_SECRETS_OP_TIMEOUT takes seconds, 1 to 300");
    if v.len() > 3 || !v.iter().all(u8::is_ascii_digit) {
        return Err(bad());
    }
    let n: u64 = std::str::from_utf8(v).ok().and_then(|s| s.parse().ok()).ok_or_else(bad)?;
    if (1..=300).contains(&n) {
        Ok(n)
    } else {
        Err(bad())
    }
}

fn env_vault() -> Res<Option<String>> {
    match std::env::var_os("ADE_SECRETS_OP_VAULT").filter(|v| !v.is_empty()) {
        Some(v) => valid_vault(v.as_bytes()).map(Some),
        None => Ok(None),
    }
}

/// The vault in `<home>/op-vault`, if one is recorded.
pub fn recorded_vault(home: &Path) -> Res<Option<String>> {
    let f = join(home, "op-vault");
    if !f.is_file() {
        return Ok(None);
    }
    let mut s = fs::read(&f).unwrap_or_default();
    s.retain(|&c| c != 0);
    while s.last() == Some(&b'\n') {
        s.pop();
    }
    valid_vault(&s).map(Some).map_err(|_| {
        Exit::failed(format!(
            "{}/op-vault names no vault ade-secrets can use; fix it with: ADE_SECRETS_OP_VAULT=<name> ade-secrets store 1password",
            show(home)
        ))
    })
}

pub fn record_vault(home: &Path, v: &str) {
    let _ = fs::write(join(home, "op-vault"), format!("{v}\n"));
}

/// The store's settings for a command: the recorded vault (a different ADE_SECRETS_OP_VAULT is refused, never
/// followed), else ADE_SECRETS_OP_VAULT (recorded by the first set); and the deadline.
pub fn config(home: &Path) -> Res<Op> {
    let secs = timeout(std::env::var_os("ADE_SECRETS_OP_TIMEOUT").as_deref())?;
    let env = env_vault()?;
    let vault = match (recorded_vault(home)?, env) {
        (Some(r), Some(e)) if r != e => {
            return Err(Exit::usage(format!(
                "ADE_SECRETS_OP_VAULT={e} but the recorded vault is {r}; nothing is changed silently: to change it: ade-secrets store 1password"
            )))
        }
        (Some(r), _) => r,
        (None, Some(e)) => e,
        (None, None) => return Err(Exit::usage(NO_VAULT)),
    };
    Ok(Op { vault, secs })
}

/// The vault `ade-secrets store 1password` records: ADE_SECRETS_OP_VAULT (which also replaces a damaged record), else
/// the one recorded already.
pub fn vault_for_store(home: &Path) -> Res<(String, Option<String>)> {
    let env = env_vault()?;
    let recorded = match recorded_vault(home) {
        Ok(r) => r,
        Err(_) if env.is_some() => None,
        Err(e) => return Err(e),
    };
    match env.or_else(|| recorded.clone()) {
        Some(v) => Ok((v, recorded)),
        None => Err(Exit::usage(NO_VAULT)),
    }
}

/// The item's title, `ade-secrets.<name>`.
pub fn title(name: &str) -> String {
    format!("{PREFIX}{name}")
}

/// The secret reference `op read` takes: `op://<vault>/ade-secrets.<name>/password`.
pub fn reference(vault: &str, name: &str) -> String {
    format!("op://{vault}/{}/{FIELD}", title(name))
}

/// The JSON item template for `op item create -` and `op item edit` (on stdin), in a buffer wiped on drop: a Password
/// item titled `ade-secrets.<name>`, the value in the concealed field `password`. None when the value is not UTF-8
/// text (JSON cannot carry it).
pub fn template(name: &str, val: &[u8]) -> Option<Zeroizing<Vec<u8>>> {
    let text = std::str::from_utf8(val).ok()?;
    let mut t = Zeroizing::new(Vec::with_capacity(val.len() * 6 + name.len() + 192));
    t.extend_from_slice(b"{\"title\":");
    json_string(&mut t, &title(name));
    t.extend_from_slice(b",\"category\":\"PASSWORD\",\"fields\":[{\"id\":\"password\",\"type\":\"CONCEALED\",");
    t.extend_from_slice(b"\"purpose\":\"PASSWORD\",\"label\":\"password\",\"value\":");
    json_string(&mut t, text);
    t.extend_from_slice(b"}]}\n");
    Some(t)
}

/// A JSON string: quotes, backslashes and control characters escaped; everything else as it is (UTF-8).
fn json_string(out: &mut Vec<u8>, s: &str) {
    out.push(b'"');
    for &c in s.as_bytes() {
        match c {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            0..=0x1f => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.extend_from_slice(b"\\u00");
                out.push(HEX[(c >> 4) as usize]);
                out.push(HEX[(c & 15) as usize]);
            }
            _ => out.push(c),
        }
    }
    out.push(b'"');
}

/// The string members named in `keys` of each object in a JSON array (`op vault list` and `op item list` with
/// `--format json`), object by object. Members of nested objects and arrays (an item's `vault`, its `urls`) are
/// skipped, and so is every member whose value is not a string. None when the text is not such an array.
pub fn objects(json: &[u8], keys: &[&str]) -> Option<Vec<Vec<(String, String)>>> {
    let mut p = Scan { s: json, i: 0 };
    let mut out = Vec::new();
    p.ws();
    p.eat(b'[')?;
    p.ws();
    if p.eat(b']').is_some() {
        return p.end().then_some(out);
    }
    loop {
        p.ws();
        p.eat(b'{')?;
        let mut obj = Vec::new();
        p.ws();
        if p.eat(b'}').is_none() {
            loop {
                p.ws();
                let k = p.string()?;
                p.ws();
                p.eat(b':')?;
                p.ws();
                if p.peek()? == b'"' {
                    let v = p.string()?;
                    if keys.contains(&k.as_str()) {
                        obj.push((k, v));
                    }
                } else {
                    p.skip_value()?;
                }
                p.ws();
                match p.next()? {
                    b',' => continue,
                    b'}' => break,
                    _ => return None,
                }
            }
        }
        out.push(obj);
        p.ws();
        match p.next()? {
            b',' => continue,
            b']' => break,
            _ => return None,
        }
    }
    p.end().then_some(out)
}

struct Scan<'a> {
    s: &'a [u8],
    i: usize,
}

impl Scan<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.i).copied()
    }
    fn next(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }
    fn eat(&mut self, c: u8) -> Option<()> {
        (self.peek()? == c).then(|| self.i += 1)
    }
    fn ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.i += 1;
        }
    }
    fn end(&mut self) -> bool {
        self.ws();
        self.i == self.s.len()
    }
    fn hex4(&mut self) -> Option<u32> {
        let h = self.s.get(self.i..self.i + 4)?;
        self.i += 4;
        u32::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok()
    }
    /// A JSON string, escapes decoded (a lone surrogate becomes U+FFFD).
    fn string(&mut self) -> Option<String> {
        self.eat(b'"')?;
        let mut out: Vec<u8> = Vec::new();
        loop {
            match self.next()? {
                b'"' => return String::from_utf8(out).ok(),
                b'\\' => {
                    let c = match self.next()? {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xd800..0xdc00).contains(&hi) && self.s.get(self.i..self.i + 2) == Some(b"\\u") {
                                self.i += 2;
                                let lo = self.hex4()?;
                                if (0xdc00..0xe000).contains(&lo) {
                                    0x10000 + ((hi - 0xd800) << 10) + (lo - 0xdc00)
                                } else {
                                    0xfffd
                                }
                            } else {
                                hi
                            };
                            char::from_u32(cp).unwrap_or('\u{fffd}')
                        }
                        _ => return None,
                    };
                    let mut b = [0u8; 4];
                    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                }
                c if c < 0x20 => return None,
                c => out.push(c),
            }
        }
    }
    /// Past one value of any kind (a nested object or array whole), its strings read for their ends only.
    fn skip_value(&mut self) -> Option<()> {
        let mut depth = 0usize;
        loop {
            self.ws();
            match self.peek()? {
                b'"' => {
                    self.string()?;
                }
                b'{' | b'[' => {
                    self.i += 1;
                    depth += 1;
                    continue;
                }
                b'}' | b']' => {
                    depth = depth.checked_sub(1)?;
                    self.i += 1;
                }
                b',' | b':' if depth > 0 => {
                    self.i += 1;
                    continue;
                }
                _ => {
                    let start = self.i;
                    while matches!(self.peek(), Some(c) if c.is_ascii_alphanumeric() || matches!(c, b'-' | b'+' | b'.')) {
                        self.i += 1;
                    }
                    if self.i == start {
                        return None;
                    }
                }
            }
            if depth == 0 {
                return Some(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_names() {
        for ok in ["Private", "Dev Keys", "team.keys_2-x", "abcdefghijklmnopqrstuvwxyz"] {
            assert_eq!(valid_vault(ok.as_bytes()).ok().as_deref(), Some(ok), "{ok}");
        }
        for bad in ["", "a/b", "-x", " lead", "trail ", "op://x", "a\nb", "Persönlich", &"a".repeat(129)] {
            assert_eq!(valid_vault(bad.as_bytes()).err().map(|e| e.code), Some(2), "{bad:?}");
        }
    }

    #[test]
    fn timeouts() {
        assert_eq!(timeout(None).ok(), Some(30));
        assert_eq!(timeout(Some(OsStr::new(""))).ok(), Some(30));
        for (v, n) in [("1", 1), ("30", 30), ("300", 300), ("007", 7)] {
            assert_eq!(timeout(Some(OsStr::new(v))).ok(), Some(n), "{v}");
        }
        for bad in ["0", "301", "abc", "-1", "1.5", " 5", "5 ", "1000", "99999999999999999999"] {
            assert_eq!(timeout(Some(OsStr::new(bad))).err().map(|e| e.code), Some(2), "{bad:?}");
        }
    }

    #[test]
    fn references() {
        assert_eq!(reference("Dev Keys", "scope.key"), "op://Dev Keys/ade-secrets.scope.key/password");
    }

    #[test]
    fn template_escapes_the_value() {
        let t = template("alpha", b"a\"b\\c\td\x01\xc3\xa9").unwrap();
        assert_eq!(
            String::from_utf8(t.to_vec()).unwrap(),
            "{\"title\":\"ade-secrets.alpha\",\"category\":\"PASSWORD\",\"fields\":[{\"id\":\"password\",\"type\":\"CONCEALED\",\"purpose\":\"PASSWORD\",\"label\":\"password\",\"value\":\"a\\\"b\\\\c\\u0009d\\u0001\u{e9}\"}]}\n"
        );
        assert!(template("alpha", b"\xff").is_none());
    }

    #[test]
    fn template_round_trips_through_the_scan() {
        // the template is one object: wrapped in an array, the scan reads its title back
        let t = template("alpha", b"x\"},{\"title\":\"ade-secrets.evil\"").unwrap();
        let mut a = b"[".to_vec();
        a.extend_from_slice(&t);
        a.push(b']');
        let o = objects(&a, &["title"]).unwrap();
        assert_eq!(o, vec![vec![("title".to_string(), "ade-secrets.alpha".to_string())]]);
    }

    #[test]
    fn objects_reads_top_level_strings_only() {
        let j = br#"[
          {"id": "i1", "title": "ade-secrets.alpha", "version": 2, "vault": {"id": "v1", "name": "Private"},
           "tags": ["ade-secrets.beta"], "urls": [{"label": "title", "href": "x"}], "additional_information": "ade-secrets.beta",
           "trashed": false, "n": -1.5e3, "z": null},
          {"title": "a\u0026b \"q\" \ud83d\ude00", "id": "i2"},
          {}
        ]"#;
        let o = objects(j, &["title", "id"]).unwrap();
        assert_eq!(o.len(), 3);
        assert_eq!(o[0], vec![("id".into(), "i1".into()), ("title".into(), "ade-secrets.alpha".into())]);
        assert_eq!(o[1], vec![("title".into(), "a&b \"q\" \u{1f600}".into()), ("id".into(), "i2".into())]);
        assert!(o[2].is_empty());
        assert_eq!(objects(b" [ ] ", &["title"]), Some(vec![]));
        for bad in [&b""[..], b"{}", b"[", b"[{\"title\": \"x\"}", b"[{\"title\" \"x\"}]", b"[1]", b"[] x", b"No vaults"] {
            assert!(objects(bad, &["title"]).is_none(), "{:?}", String::from_utf8_lossy(bad));
        }
    }
}
