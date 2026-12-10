//! Every call that needs `unsafe`, and nothing else does (main.rs denies unsafe code): process information (`/proc`
//! on Linux, `sysctl` on macOS), the terminal (hidden prompts), signals, the clearer's fork, the unbuffered stdout,
//! and the file-mode mask.
#![allow(unsafe_code)]

use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

// ---------------------------------------------------------------- process start

/// A closed pipe ends the binary as it ends the script (the Rust runtime ignores SIGPIPE before main).
pub fn sigpipe_default() {
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
}

/// While it lives, a child that stops reading its stdin cannot end the binary: the write fails with EPIPE instead.
pub struct SigpipeIgnored(());

impl SigpipeIgnored {
    pub fn new() -> SigpipeIgnored {
        unsafe {
            libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        }
        SigpipeIgnored(())
    }
}

impl Drop for SigpipeIgnored {
    fn drop(&mut self) {
        sigpipe_default();
    }
}

/// Before the binary exits: wait until a terminal on stdout or stderr has taken what was written to it. On a macOS
/// pseudo-terminal, output still queued when a quick process exits can be lost (the script, slower to exit, never
/// showed it). SIGTTOU is ignored for the call, so a background job is not stopped by it.
pub fn drain_terminal_output() {
    unsafe {
        let old = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        for fd in [1, 2] {
            if libc::isatty(fd) == 1 {
                libc::tcdrain(fd);
            }
        }
        libc::signal(libc::SIGTTOU, old);
    }
}

/// umask 077, as the script sets it: every file and folder it makes is the user's only.
pub fn umask_private() {
    unsafe {
        libc::umask(0o077);
    }
}

pub fn euid() -> u32 {
    unsafe { libc::geteuid() }
}

/// What `command -v` finds: a file this user may run.
pub fn executable(p: &Path) -> bool {
    let Ok(c) = CString::new(p.as_os_str().as_bytes()) else { return false };
    p.is_file() && unsafe { libc::access(c.as_ptr(), libc::X_OK) } == 0
}

// ---------------------------------------------------------------- stdout

/// One unbuffered write of all the parts to stdout (writev); continued only when the kernel takes part of it.
pub fn write_out(parts: &[&[u8]]) -> io::Result<()> {
    let mut iov: Vec<libc::iovec> = parts
        .iter()
        .filter(|p| !p.is_empty())
        .map(|p| libc::iovec { iov_base: p.as_ptr() as *mut libc::c_void, iov_len: p.len() })
        .collect();
    let mut i = 0;
    while i < iov.len() {
        let n = unsafe { libc::writev(1, iov[i..].as_ptr(), (iov.len() - i) as libc::c_int) };
        if n < 0 {
            let e = io::Error::last_os_error();
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        let mut n = n as usize;
        while i < iov.len() && n >= iov[i].iov_len {
            n -= iov[i].iov_len;
            i += 1;
        }
        if i < iov.len() && n > 0 {
            iov[i].iov_base = unsafe { (iov[i].iov_base as *mut u8).add(n) } as *mut libc::c_void;
            iov[i].iov_len -= n;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- the terminal

/// A terminal's settings (what `stty -g` saves), and the changes the script makes to them.
#[derive(Clone, Copy)]
pub struct Mode(libc::termios);

impl Mode {
    /// `read -s`: no echo of the line (stty -echo, and bash's ECHOK and ECHONL too)
    pub fn hidden(mut self) -> Mode {
        self.0.c_lflag &= !(libc::ECHO | libc::ECHOK | libc::ECHONL);
        self
    }
    /// `stty -echo`: the vault's resting state
    pub fn echo_off(mut self) -> Mode {
        self.0.c_lflag &= !libc::ECHO;
        self
    }
    /// `stty echo icanon`: a visible line
    pub fn visible(mut self) -> Mode {
        self.0.c_lflag |= libc::ECHO | libc::ICANON;
        self
    }
    /// `read -rsn1`: one key, unechoed, as bash sets it (signals still on, a carriage return read as a newline)
    pub fn key(mut self) -> Mode {
        self.0.c_lflag &= !(libc::ICANON | libc::ECHO | libc::ECHOK | libc::ECHONL);
        self.0.c_lflag |= libc::ISIG | libc::IEXTEN;
        self.0.c_iflag |= libc::ICRNL;
        self.0.c_iflag &= !libc::INLCR;
        self.0.c_cc[libc::VMIN] = 1;
        self.0.c_cc[libc::VTIME] = 0;
        self
    }
    #[cfg(test)]
    pub fn echoes(&self) -> bool {
        self.0.c_lflag & libc::ECHO != 0
    }
}

pub fn tty_mode(f: &File) -> Option<Mode> {
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    if unsafe { libc::tcgetattr(f.as_raw_fd(), &mut t) } == 0 {
        Some(Mode(t))
    } else {
        None
    }
}

pub fn set_tty_mode(f: &File, m: &Mode) -> bool {
    unsafe { libc::tcsetattr(f.as_raw_fd(), libc::TCSADRAIN, &m.0) == 0 }
}

pub enum Ready {
    Yes,
    Timeout,
    Interrupted,
}

/// Wait until `f` has input, at most `ms` milliseconds (`None`: no limit). `select`, not `poll`: macOS's poll does not
/// work on a terminal device (it reports POLLNVAL at once, so a timed read would block).
pub fn wait_readable(f: &File, ms: Option<u64>) -> Ready {
    let fd = f.as_raw_fd();
    if fd < 0 || fd as usize >= libc::FD_SETSIZE {
        return Ready::Yes; // cannot be watched: the read blocks
    }
    let mut set: libc::fd_set = unsafe { std::mem::zeroed() };
    unsafe { libc::FD_SET(fd, &mut set) };
    let mut tv = ms.map(|m| libc::timeval {
        tv_sec: (m / 1000).min(i32::MAX as u64) as libc::time_t,
        tv_usec: ((m % 1000) * 1000) as libc::suseconds_t,
    });
    let tvp = tv.as_mut().map_or(std::ptr::null_mut(), |t| t as *mut libc::timeval);
    match unsafe { libc::select(fd + 1, &mut set, std::ptr::null_mut(), std::ptr::null_mut(), tvp) } {
        0 => Ready::Timeout,
        n if n > 0 => Ready::Yes,
        _ if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => Ready::Interrupted,
        _ => Ready::Yes, // let the read report the error
    }
}

// ---------------------------------------------------------------- signals

static CAUGHT: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    CAUGHT.store(true, Ordering::SeqCst);
}

/// Ctrl-C, TERM or HUP arrived while a `Catch` was in place (the script's `trap 'exit 130' INT TERM HUP`).
pub fn caught() -> bool {
    CAUGHT.load(Ordering::SeqCst)
}

fn set_action(sig: libc::c_int, handler: libc::sighandler_t) -> libc::sigaction {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handler;
        sa.sa_flags = 0; // no SA_RESTART: a read waiting on the terminal returns, so the prompt can be put back
        libc::sigemptyset(&mut sa.sa_mask);
        let mut old: libc::sigaction = std::mem::zeroed();
        libc::sigaction(sig, &sa, &mut old);
        old
    }
}

fn restore_action(sig: libc::c_int, old: &libc::sigaction) {
    unsafe {
        libc::sigaction(sig, old, std::ptr::null_mut());
    }
}

/// While it lives, INT, TERM and HUP set `caught()` and interrupt a blocked read, instead of ending the process. The
/// old actions come back in the process that made it only: a clearer forked meanwhile keeps HUP ignored.
pub struct Catch(Vec<(libc::c_int, libc::sigaction)>, u32);

impl Catch {
    pub fn new() -> Catch {
        let h = on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        Catch([libc::SIGINT, libc::SIGTERM, libc::SIGHUP].iter().map(|&s| (s, set_action(s, h))).collect(), std::process::id())
    }
}

impl Drop for Catch {
    fn drop(&mut self) {
        if std::process::id() != self.1 {
            return; // the forked clearer: become_background sets its signals
        }
        for (s, old) in self.0.iter().rev() {
            restore_action(*s, old);
        }
    }
}

/// While it lives, ^Z (SIGTSTP) is ignored: the vault's reveal cannot be stopped with a value on screen.
pub struct NoStop(libc::sigaction);

impl NoStop {
    pub fn new() -> NoStop {
        NoStop(set_action(libc::SIGTSTP, libc::SIG_IGN))
    }
}

impl Drop for NoStop {
    fn drop(&mut self) {
        restore_action(libc::SIGTSTP, &self.0);
    }
}

/// Send TERM, as the script's `kill "$pid"`.
pub fn terminate(pid: u32) {
    unsafe {
        libc::kill(pid as libc::pid_t, libc::SIGTERM);
    }
}

// ---------------------------------------------------------------- the clipboard clearer

/// While it lives, SIGHUP is ignored: a copy forked meanwhile starts with it ignored (the script's `trap '' HUP`
/// before `( ... ) &`).
pub struct NoHup(libc::sigaction);

impl NoHup {
    pub fn new() -> NoHup {
        NoHup(set_action(libc::SIGHUP, libc::SIG_IGN))
    }
}

impl Drop for NoHup {
    fn drop(&mut self) {
        restore_action(libc::SIGHUP, &self.0);
    }
}

pub enum Fork {
    Parent,
    Child,
}

/// The script's `( ... ) &`: a copy of this process. The caller wipes every value before it forks.
pub fn fork() -> io::Result<Fork> {
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        0 => Ok(Fork::Child),
        _ => Ok(Fork::Parent),
    }
}

/// In the forked clearer: what a background subshell gets (`trap '' HUP`; INT and QUIT ignored as in any
/// background job; TERM and ^Z as usual), and stdin, stdout and stderr on /dev/null (`exec </dev/null >/dev/null 2>&1`).
pub fn become_background() {
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGINT, libc::SIG_IGN);
        libc::signal(libc::SIGQUIT, libc::SIG_IGN);
        libc::signal(libc::SIGTERM, libc::SIG_DFL);
        libc::signal(libc::SIGTSTP, libc::SIG_DFL);
    }
    if let Ok(null) = std::fs::OpenOptions::new().read(true).write(true).open("/dev/null") {
        for fd in 0..3 {
            unsafe {
                libc::dup2(null.as_raw_fd(), fd);
            }
        }
    }
}

/// Collect clearers that have finished (the vault lives on after its copies).
pub fn reap() {
    while unsafe { libc::waitpid(-1, std::ptr::null_mut(), libc::WNOHANG) } > 0 {}
}

// ---------------------------------------------------------------- a child's stdin, with a deadline

/// Write all of `data` to a pipe before `deadline`; false if the deadline passes first. A reader that closes early
/// is not an error (EPIPE): the child's exit status decides.
pub fn write_until(f: &impl AsRawFd, data: &[u8], deadline: Instant) -> bool {
    let fd = f.as_raw_fd();
    let _p = SigpipeIgnored::new();
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
    }
    let mut off = 0;
    while off < data.len() {
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let mut p = libc::pollfd { fd, events: libc::POLLOUT, revents: 0 };
        let r = unsafe { libc::poll(&mut p, 1, ms) };
        if r == 0 {
            return false;
        }
        if r < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return false;
        }
        let n = unsafe { libc::write(fd, data[off..].as_ptr() as *const libc::c_void, data.len() - off) };
        if n < 0 {
            let e = io::Error::last_os_error();
            match e.raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => continue,
                Some(libc::EPIPE) => return true,
                _ => return false,
            }
        }
        off += n as usize;
    }
    true
}

pub enum ReadEnd {
    Eof,
    Full,
    Deadline,
    Interrupted,
    Failed,
}

/// Read a pipe into `buf[*len..]` until end of file, a full buffer, or `deadline` (the 1password store's `op`, which
/// can wait on an approval prompt nobody answers). INT, TERM or HUP caught meanwhile (a `Catch` in place) ends it.
pub fn read_until(f: &impl AsRawFd, buf: &mut [u8], len: &mut usize, deadline: Instant) -> ReadEnd {
    let fd = f.as_raw_fd();
    loop {
        if *len >= buf.len() {
            return ReadEnd::Full;
        }
        if caught() {
            return ReadEnd::Interrupted;
        }
        let now = Instant::now();
        if now >= deadline {
            return ReadEnd::Deadline;
        }
        let ms = (deadline - now).as_millis().clamp(1, i32::MAX as u128) as libc::c_int;
        let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
        let r = unsafe { libc::poll(&mut p, 1, ms) };
        if r == 0 {
            continue; // the deadline decides, above
        }
        if r < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return ReadEnd::Failed;
        }
        let n = unsafe { libc::read(fd, buf[*len..].as_mut_ptr() as *mut libc::c_void, buf.len() - *len) };
        if n == 0 {
            return ReadEnd::Eof;
        }
        if n < 0 {
            match io::Error::last_os_error().raw_os_error() {
                Some(libc::EAGAIN) | Some(libc::EINTR) => continue,
                _ => return ReadEnd::Failed,
            }
        }
        *len += n as usize;
    }
}

// ---------------------------------------------------------------- process information (the agent guard)

/// A process's command name and arguments (the script read them with `ps`); both empty when they cannot be read.
pub struct ProcInfo {
    pub comm: Vec<u8>,
    pub args: Vec<u8>,
}

#[cfg(target_os = "linux")]
pub fn parent_of(pid: i32) -> Option<i32> {
    let s = std::fs::read(format!("/proc/{pid}/stat")).ok()?;
    let close = s.iter().rposition(|&c| c == b')')?;
    let mut w = s[close + 1..].split(|&c| c == b' ').filter(|x| !x.is_empty());
    w.next()?; // the state
    std::str::from_utf8(w.next()?).ok()?.parse().ok()
}

#[cfg(target_os = "linux")]
pub fn proc_info(pid: i32) -> ProcInfo {
    let mut comm = std::fs::read(format!("/proc/{pid}/comm")).unwrap_or_default();
    while comm.last() == Some(&b'\n') {
        comm.pop();
    }
    let cmdline = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let mut words: Vec<&[u8]> = cmdline.split(|&c| c == 0).collect();
    if words.last() == Some(&&b""[..]) {
        words.pop();
    }
    let mut args = words.join(&b' ');
    if args.is_empty() && !comm.is_empty() {
        args = [&b"["[..], &comm, b"]"].concat(); // ps shows a process without arguments so
    }
    ProcInfo { comm, args }
}

// struct kinfo_proc (sys/sysctl.h), the same on arm64 and x86_64: 648 bytes, kp_proc.p_comm at 243 (17 bytes),
// kp_eproc.e_ppid at 560. The cargo tests read both for their own process, on the Mac they run on:
// parent_of_this_process_is_its_parent (e_ppid) and kinfo_comm_names_this_process (p_comm).
#[cfg(target_os = "macos")]
const KINFO_SIZE: usize = 648;
#[cfg(target_os = "macos")]
const KINFO_COMM: usize = 243;
#[cfg(target_os = "macos")]
const KINFO_PPID: usize = 560;

#[cfg(target_os = "macos")]
fn sysctl(mib: &mut [libc::c_int], buf: &mut [u8]) -> Option<usize> {
    let mut len = buf.len();
    let r = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as libc::c_uint,
            buf.as_mut_ptr() as *mut libc::c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if r == 0 {
        Some(len)
    } else {
        None
    }
}

#[cfg(target_os = "macos")]
fn kinfo(pid: i32) -> Option<[u8; KINFO_SIZE]> {
    let mut b = [0u8; KINFO_SIZE];
    match sysctl(&mut [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid], &mut b) {
        Some(KINFO_SIZE) => Some(b),
        _ => None,
    }
}

#[cfg(target_os = "macos")]
pub fn parent_of(pid: i32) -> Option<i32> {
    let b = kinfo(pid)?;
    let mut p = [0u8; 4];
    p.copy_from_slice(&b[KINFO_PPID..KINFO_PPID + 4]);
    Some(i32::from_ne_bytes(p))
}

#[cfg(target_os = "macos")]
pub fn proc_info(pid: i32) -> ProcInfo {
    let Some(k) = kinfo(pid) else { return ProcInfo { comm: Vec::new(), args: Vec::new() } };
    let c = &k[KINFO_COMM..KINFO_COMM + 17];
    let ucomm = c[..c.iter().position(|&x| x == 0).unwrap_or(c.len())].to_vec();
    // ps shows argv[0] as comm, and argv joined by spaces as args (KERN_PROCARGS2: argc, the exec path, argv...)
    let mut max = [0u8; 4];
    let argmax = match sysctl(&mut [libc::CTL_KERN, libc::KERN_ARGMAX], &mut max) {
        Some(4) => i32::from_ne_bytes(max).clamp(4096, 4 << 20) as usize,
        _ => 1 << 20,
    };
    let mut buf = vec![0u8; argmax];
    let argv: Option<Vec<Vec<u8>>> = sysctl(&mut [libc::CTL_KERN, libc::KERN_PROCARGS2, pid], &mut buf).and_then(|n| {
        let b = &buf[..n.min(buf.len())];
        if b.len() < 4 {
            return None;
        }
        let argc = i32::from_ne_bytes([b[0], b[1], b[2], b[3]]).max(0) as usize;
        let mut i = 4;
        while i < b.len() && b[i] != 0 {
            i += 1; // the exec path
        }
        while i < b.len() && b[i] == 0 {
            i += 1;
        }
        let mut v = Vec::new();
        while v.len() < argc && i < b.len() {
            let end = b[i..].iter().position(|&x| x == 0).map_or(b.len(), |e| i + e);
            v.push(b[i..end].to_vec());
            i = end + 1;
        }
        Some(v)
    });
    match argv {
        Some(v) if !v.is_empty() => ProcInfo { comm: v[0].clone(), args: v.join(&b' ') },
        Some(_) => ProcInfo { comm: ucomm, args: Vec::new() },
        None => {
            let args = [&b"("[..], &ucomm, b")"].concat();
            ProcInfo { comm: ucomm, args }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_modes_turn_echo_off_and_back_on() {
        let m = Mode(unsafe { std::mem::zeroed() }).visible();
        assert!(m.echoes());
        assert!(!m.echo_off().echoes());
        assert!(!m.hidden().echoes());
        let k = m.key();
        assert!(!k.echoes());
        assert_eq!(k.0.c_lflag & libc::ICANON, 0);
        assert_ne!(k.0.c_lflag & libc::ISIG, 0);
        assert_eq!(k.0.c_cc[libc::VMIN], 1);
    }

    #[test]
    fn parent_of_this_process_is_its_parent() {
        let me = std::process::id() as i32;
        assert_eq!(parent_of(me), Some(std::os::unix::process::parent_id() as i32));
    }
    /// this test binary's file name, its first `n` bytes (what the kernel keeps as the command name)
    fn exe_name(n: usize) -> Vec<u8> {
        let exe = std::env::args_os().next().unwrap();
        let name = std::path::Path::new(&exe).file_name().unwrap().as_bytes();
        name[..name.len().min(n)].to_vec()
    }
    #[test]
    fn proc_info_names_this_process() {
        let p = proc_info(std::process::id() as i32);
        let exe = std::env::args_os().next().unwrap();
        // the command name is argv[0] on macOS (as the script's ps prints it), and /proc/PID/comm on Linux: the file
        // name, cut to 15 bytes
        #[cfg(target_os = "macos")]
        assert_eq!(p.comm, exe.as_bytes());
        #[cfg(target_os = "linux")]
        assert_eq!(p.comm, exe_name(15));
        assert!(p.args.starts_with(exe.as_bytes()));
    }
    #[cfg(target_os = "macos")]
    #[test]
    fn kinfo_comm_names_this_process() {
        let k = kinfo(std::process::id() as i32).expect("kinfo_proc of this process");
        let c = &k[KINFO_COMM..KINFO_COMM + 17];
        let end = c.iter().position(|&x| x == 0).expect("p_comm ends in a NUL");
        assert_eq!(&c[..end], &exe_name(16)[..]);
    }
    #[test]
    fn a_process_that_does_not_exist_cannot_be_read() {
        assert_eq!(parent_of(i32::MAX - 7), None);
        assert!(proc_info(i32::MAX - 7).args.is_empty());
    }

    // ------------------------------------------------ the clearer and SIGHUP (story S9)

    /// Signal actions belong to the whole process: the tests that change them take turns.
    static SIGNALS: std::sync::Mutex<()> = std::sync::Mutex::new(());
    fn turn() -> std::sync::MutexGuard<'static, ()> {
        SIGNALS.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn action(sig: libc::c_int) -> libc::sighandler_t {
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            libc::sigaction(sig, std::ptr::null(), &mut sa);
            sa.sa_sigaction
        }
    }
    fn catch_handler() -> libc::sighandler_t {
        on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t
    }
    /// start_clearer, then in the forked copy: `first` (as the copy's unwinding would), then the copy writes its SIGHUP
    /// action (`ign`, `dfl` or `hnd`) and its pid to a temp file, and waits: no clipboard tool runs, the test harness
    /// never runs in the copy, and nothing in src/ calls _exit (tests/test_rust.sh unsafe_in_os). The parent kills and
    /// reaps that pid, once it is its own child, and returns the action the copy wrote.
    fn clearer_hup(tag: &str, first: impl FnOnce()) -> String {
        let path = std::env::temp_dir().join(format!("ade-secrets-hup-{}-{tag}", std::process::id()));
        let f = File::create(&path).expect("a temp file");
        let r = crate::clip::start_clearer(crate::clip::Clip::Xclip, String::new(), 1);
        if r.is_err() {
            first();
            let a: &[u8; 3] = match action(libc::SIGHUP) {
                libc::SIG_IGN => b"ign",
                libc::SIG_DFL => b"dfl",
                _ => b"hnd",
            };
            let mut w = [0u8; 7]; // no allocation in the copy of a threaded process
            w[..3].copy_from_slice(a);
            unsafe {
                w[3..].copy_from_slice(&libc::getpid().to_ne_bytes());
                libc::write(f.as_raw_fd(), w.as_ptr() as *const libc::c_void, w.len());
                loop {
                    libc::pause();
                }
            }
        }
        drop(f);
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        let mut got = Vec::new();
        while got.len() < 7 && Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
            got = std::fs::read(&path).unwrap_or_default();
        }
        let _ = std::fs::remove_file(&path);
        if got.len() < 7 {
            return String::from_utf8_lossy(&got).into_owned();
        }
        let pid = i32::from_ne_bytes([got[3], got[4], got[5], got[6]]);
        if pid > 1 && parent_of(pid) == Some(std::process::id() as i32) {
            unsafe {
                libc::kill(pid, libc::SIGKILL);
                libc::waitpid(pid, std::ptr::null_mut(), 0);
            }
        }
        String::from_utf8_lossy(&got[..3]).into_owned()
    }

    #[test]
    fn binary_clearer_starts_with_hup_ignored() {
        let _turn = turn();
        let old = set_action(libc::SIGHUP, libc::SIG_DFL);
        let got = clearer_hup("starts", || {});
        let after = action(libc::SIGHUP);
        restore_action(libc::SIGHUP, &old);
        assert_eq!(got, "ign", "the clearer started with SIGHUP {got}: a hang-up before become_background kills it");
        assert_eq!(after, libc::SIG_DFL, "the parent's SIGHUP is not SIG_DFL again after start_clearer");
    }

    #[test]
    fn binary_parent_hup_kept() {
        let _turn = turn();
        let old = set_action(libc::SIGHUP, catch_handler()); // as an os::Catch sets it
        let got = clearer_hup("kept", || {});
        let after = action(libc::SIGHUP);
        restore_action(libc::SIGHUP, &old);
        assert_eq!(got, "ign");
        assert_eq!(after, catch_handler(), "the parent's SIGHUP handler is not the one set before start_clearer");
    }

    #[test]
    fn binary_clearer_keeps_hup_ignored_through_a_catch() {
        let _turn = turn();
        let sigs = [libc::SIGINT, libc::SIGTERM, libc::SIGHUP];
        let old: Vec<libc::sigaction> = sigs.iter().map(|&s| set_action(s, libc::SIG_DFL)).collect();
        let mut catch = Some(Catch::new()); // the vault's, alive while Enter copies an entry
        let got = clearer_hup("catch", || drop(catch.take())); // the copy unwinds out of cmd_vault: the Catch drops
        let held: Vec<libc::sighandler_t> = sigs.iter().map(|&s| action(s)).collect();
        drop(catch);
        let after: Vec<libc::sighandler_t> = sigs.iter().map(|&s| action(s)).collect();
        for (s, o) in sigs.iter().zip(&old).rev() {
            restore_action(*s, o);
        }
        assert_eq!(got, "ign", "the clearer's SIGHUP after the vault's Catch dropped in it: {got}");
        assert_eq!(held, vec![catch_handler(); 3], "the parent's Catch does not hold INT, TERM and HUP after the fork");
        assert_eq!(after, vec![libc::SIG_DFL; 3], "the parent's Catch did not put INT, TERM and HUP back");
    }
}
