//! The metadata file: one line per entry, `name\tstore\tkind\tused-by\tcreated\trotated\thelper`; never a value.
//! Fields are compared byte for byte (the script's awk compared numbers that look alike, such as 01 and 1, as equal).

use std::fs;
use std::io::Write;
use std::path::Path;

pub struct Line(Vec<Vec<u8>>);

impl Line {
    pub fn parse(l: &[u8]) -> Line {
        Line(l.split(|&c| c == b'\t').map(|f| f.to_vec()).collect())
    }
    /// field `i`, counted from 1 as `cut -f` counts; empty when the line has fewer
    pub fn field(&self, i: usize) -> &[u8] {
        self.0.get(i - 1).map_or(&b""[..], |f| f.as_slice())
    }
    pub fn helper(&self) -> bool {
        self.field(7) == b"yes"
    }
}

/// The lines of the file, as awk reads them (a last line without a newline counts); None when it is not a file.
pub fn lines(meta: &Path) -> Option<Vec<Vec<u8>>> {
    if !meta.is_file() {
        return None;
    }
    let data = fs::read(meta).ok()?;
    let mut v: Vec<Vec<u8>> = data.split(|&c| c == b'\n').map(|l| l.to_vec()).collect();
    if data.last() == Some(&b'\n') || data.is_empty() {
        v.pop();
    }
    Some(v)
}

fn is(l: &[u8], name: &[u8], store: &str) -> bool {
    let line = Line::parse(l);
    line.field(1) == name && line.field(2) == store.as_bytes()
}

/// meta_line: the first line for this name in this store
pub fn line(meta: &Path, name: &[u8], store: &str) -> Option<Line> {
    lines(meta)?.iter().find(|l| is(l, name, store)).map(|l| Line::parse(l))
}

/// meta_names: the names in a store, sorted bytewise (`sort` with LC_ALL=C)
pub fn names(meta: &Path, store: &str) -> Vec<Vec<u8>> {
    let mut v: Vec<Vec<u8>> = lines(meta)
        .unwrap_or_default()
        .iter()
        .map(|l| Line::parse(l))
        .filter(|l| l.field(2) == store.as_bytes())
        .map(|l| l.field(1).to_vec())
        .collect();
    v.sort();
    v
}

/// The lines of one store, sorted (the vault's `awk '$2 == s' | sort`).
pub fn store_lines(meta: &Path, store: &str) -> Vec<Line> {
    let mut v: Vec<Vec<u8>> =
        lines(meta).unwrap_or_default().into_iter().filter(|l| Line::parse(l).field(2) == store.as_bytes()).collect();
    v.sort();
    v.iter().map(|l| Line::parse(l)).collect()
}

/// same_but_case: an entry of the store whose name differs from `name` only in case
pub fn same_but_case(meta: &Path, name: &[u8], store: &str) -> Option<Vec<u8>> {
    lines(meta)?.iter().map(|l| Line::parse(l)).find_map(|l| {
        let n = l.field(1);
        (l.field(2) == store.as_bytes() && n != name && n.eq_ignore_ascii_case(name)).then(|| n.to_vec())
    })
}

fn rewrite(meta: &Path, name: &[u8], store: &str, add: Option<&[&[u8]; 7]>) {
    let mut tmp = meta.as_os_str().to_owned();
    tmp.push(format!(".tmp.{}", std::process::id()));
    let mut out = Vec::new();
    for l in lines(meta).unwrap_or_default() {
        if !is(&l, name, store) {
            out.extend_from_slice(&l);
            out.push(b'\n');
        }
    }
    if let Some(f) = add {
        out.extend_from_slice(&f.join(&b'\t'));
        out.push(b'\n');
    } else if !meta.is_file() {
        return; // meta_del: nothing to remove from
    }
    let ok = fs::File::create(&tmp).and_then(|mut t| t.write_all(&out)).is_ok();
    if ok {
        let _ = fs::rename(&tmp, meta);
    }
}

/// meta_put: name store kind used-by created rotated helper; the entry's old line goes
pub fn put(meta: &Path, f: [&[u8]; 7]) {
    let (name, store) = (f[0], String::from_utf8_lossy(f[1]).into_owned());
    rewrite(meta, name, &store, Some(&f));
}

/// meta_del: the entry's line goes
pub fn del(meta: &Path, name: &[u8], store: &str) {
    rewrite(meta, name, store, None);
}
