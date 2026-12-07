//! The clipboard: chosen by ADE_SECRETS_CLIPBOARD or found (macOS, Wayland, X11), never over SSH without a display.
//! The value goes to the tool on stdin; the clearer, a forked copy of this process, clears the clipboard later only if
//! it still holds what was copied (compared by SHA-256, as the script compares with python3's hashlib).

use crate::exit::{Exit, Res};
use crate::os;
use crate::run::{self, tool};
use crate::sha256::Sha256;
use crate::store::on_path;
use std::io::Read;
use std::process::{Command, Stdio};
use std::time::Duration;
use zeroize::Zeroizing;

const JXA_PUT: &str = r#"ObjC.import("AppKit"); var d = $.NSFileHandle.fileHandleWithStandardInput.readDataToEndOfFile;
var s = $.NSString.alloc.initWithDataEncoding(d, $.NSUTF8StringEncoding); var pb = $.NSPasteboard.generalPasteboard;
pb.clearContents; pb.setStringForType(s, "public.utf8-plain-text");
pb.setStringForType("", "org.nspasteboard.ConcealedType"); pb.setStringForType("", "org.nspasteboard.TransientType"); undefined"#;
const JXA_CLEAR: &str = r#"ObjC.import("AppKit"); $.NSPasteboard.generalPasteboard.clearContents; undefined"#;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Clip {
    Macos,
    Wayland,
    Xclip,
    Xsel,
}

fn set(v: &str) -> bool {
    std::env::var_os(v).is_some_and(|s| !s.is_empty())
}

/// clip_need: the clipboard to use, or exit 4 when there is none here
pub fn need() -> Res<Clip> {
    let chosen = std::env::var_os("ADE_SECRETS_CLIPBOARD").filter(|k| !k.is_empty());
    let mut k: Option<Clip> = match chosen {
        Some(c) => match c.as_encoded_bytes() {
            b"macos" => Some(Clip::Macos),
            b"wayland" => Some(Clip::Wayland),
            b"xclip" => Some(Clip::Xclip),
            b"xsel" => Some(Clip::Xsel),
            b"none" => None,
            _ => return Err(Exit::usage("unknown clipboard (ADE_SECRETS_CLIPBOARD=macos|wayland|xclip|xsel)")),
        },
        None => {
            if cfg!(target_os = "macos") {
                Some(Clip::Macos)
            } else if set("WAYLAND_DISPLAY") && on_path("wl-copy") {
                Some(Clip::Wayland)
            } else if set("DISPLAY") && on_path("xclip") {
                Some(Clip::Xclip)
            } else if set("DISPLAY") && on_path("xsel") {
                Some(Clip::Xsel)
            } else {
                None
            }
        }
    };
    // over SSH the pasteboard is the remote machine's, or there is none
    if set("SSH_CONNECTION") || set("SSH_CLIENT") || set("SSH_TTY") {
        if k == Some(Clip::Macos) {
            k = None;
        }
        if !set("DISPLAY") && !set("WAYLAND_DISPLAY") {
            k = None;
        }
    }
    k.ok_or_else(|| Exit::no_clipboard("no clipboard here (over SSH, or without a display, there is none to use); run this in a local terminal"))
}

impl Clip {
    fn put_cmd(self) -> Command {
        match self {
            Clip::Macos => tool("osascript", ["-l", "JavaScript", "-e", JXA_PUT]),
            Clip::Wayland => tool("wl-copy", [] as [&str; 0]),
            Clip::Xclip => tool("xclip", ["-selection", "clipboard", "-in"]),
            Clip::Xsel => tool("xsel", ["--clipboard", "--input"]),
        }
    }

    fn get_cmd(self) -> Command {
        match self {
            Clip::Macos => tool("pbpaste", [] as [&str; 0]),
            Clip::Wayland => tool("wl-paste", ["--no-newline"]),
            Clip::Xclip => tool("xclip", ["-selection", "clipboard", "-out"]),
            Clip::Xsel => tool("xsel", ["--clipboard", "--output"]),
        }
    }

    /// clip_put: the value on the tool's stdin
    pub fn put(self, val: &[u8]) -> Res<bool> {
        run::run(self.put_cmd(), Some(val))
    }

    /// clip_get, as `$(clip_get)` keeps it (the tool's status is not checked, as the script does not check it). A
    /// clipboard over 1 MiB is refused whole, never cut (the bytes read are wiped by the capture).
    pub fn get(self) -> Res<Zeroizing<Vec<u8>>> {
        let (_, over, v) = run::capture_capped(self.get_cmd(), None)?;
        if over {
            return Err(Exit::failed("the clipboard holds more than 1 MiB; nothing stored"));
        }
        Ok(v)
    }

    /// clip_clear
    pub fn clear(self) {
        let mut c = match self {
            Clip::Macos => tool("osascript", ["-l", "JavaScript", "-e", JXA_CLEAR]),
            Clip::Wayland => tool("wl-copy", ["--clear"]),
            Clip::Xclip => tool("xclip", ["-selection", "clipboard", "-in"]),
            Clip::Xsel => tool("xsel", ["--clipboard", "--clear"]),
        };
        c.stdin(Stdio::null());
        let _ = c.status();
    }

    /// `clip_get | digest`: the clipboard's bytes as they are (nothing trimmed), streamed through SHA-256
    fn digest(self) -> Option<String> {
        let mut c = self.get_cmd();
        c.stdin(Stdio::null()).stdout(Stdio::piped());
        let mut child = c.spawn().ok()?;
        let mut h = Sha256::new();
        let mut buf = Zeroizing::new(vec![0u8; 64 * 1024]);
        if let Some(mut out) = child.stdout.take() {
            loop {
                match out.read(&mut buf[..]) {
                    Ok(0) => break,
                    Ok(n) => h.update(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        }
        let _ = child.wait();
        Some(h.hex())
    }
}

/// The clearer's job: after `secs`, clear the clipboard if it still holds the bytes whose digest this is.
pub struct Clearer {
    clip: Clip,
    digest: String,
    secs: u64,
}

impl Clearer {
    /// Runs in the forked copy once it has unwound to main, so every buffer it inherited has been dropped and wiped.
    pub fn run(self) {
        os::become_background();
        std::thread::sleep(Duration::from_secs(self.secs));
        if self.clip.digest().as_deref() == Some(self.digest.as_str()) {
            self.clip.clear();
        }
    }
}

/// start_clearer: a forked copy of this process; in the copy this returns the clearer's whole exit, which unwinds to
/// main (wiping what it holds) and runs the job there.
pub fn start_clearer(clip: Clip, digest: String, secs: u64) -> Res {
    let hup = os::NoHup::new(); // the copy starts with HUP ignored: no gap before become_background
    match os::fork() {
        Ok(os::Fork::Child) => {
            std::mem::forget(hup); // unwinding must not put HUP back in the copy
            Err(Exit::clearer(Clearer { clip, digest, secs }))
        }
        Ok(os::Fork::Parent) | Err(_) => Ok(()), // hup drops: the parent's HUP is as it was
    }
}

/// Clears the clipboard when it goes out of scope, however the command ends (the script's `trap ... clip_clear' EXIT`);
/// in the process that set it only.
pub struct ClearOnDrop {
    clip: Clip,
    pid: u32,
}

impl ClearOnDrop {
    pub fn new(clip: Clip) -> ClearOnDrop {
        ClearOnDrop { clip, pid: std::process::id() }
    }
}

impl Drop for ClearOnDrop {
    fn drop(&mut self) {
        if std::process::id() == self.pid {
            self.clip.clear();
        }
    }
}
