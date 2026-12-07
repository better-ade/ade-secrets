//! The agent guard (docs/contract.md; the script's lines 74-134): an accident guard, not a boundary. Its rules are
//! the script's; the process table is read from /proc or sysctl (src/os.rs), never from ps.

use crate::exit::{Exit, Res};
use crate::os;
use std::io::IsTerminal;
use std::sync::OnceLock;

/// Claude Code sets these in the processes it spawns (Bash tool, hooks, status line, MCP servers).
const SESSION_VARS: [&str; 10] = [
    "CLAUDECODE",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_PID",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_BRIDGE_SESSION_ID",
    "CLAUDE_PROJECT_DIR",
    "CLAUDE_PLUGIN_ROOT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_SSE_PORT",
    "CLAUDE_CODE_ENTRYPOINT",
];

/// The first session variable that is set, even to nothing (the key helper inherits CLAUDE_CODE_ENTRYPOINT).
fn session_var(helper: bool) -> Option<&'static str> {
    SESSION_VARS
        .iter()
        .copied()
        .filter(|v| !(helper && *v == "CLAUDE_CODE_ENTRYPOINT"))
        .find(|v| std::env::var_os(v).is_some())
}

fn base(w: &[u8]) -> &[u8] {
    match w.iter().rposition(|&c| c == b'/') {
        Some(i) => &w[i + 1..],
        None => w,
    }
}

/// The words of a process's arguments as `set -- $a` splits them (space, tab, newline).
fn words(a: &[u8]) -> impl Iterator<Item = &[u8]> {
    a.split(|c| matches!(c, b' ' | b'\t' | b'\n')).filter(|w| !w.is_empty())
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

fn is_claude(pid: i32) -> bool {
    let p = os::proc_info(pid);
    if base(&p.comm) == b"claude" {
        return true;
    }
    if contains(&p.args, b"@anthropic-ai/claude-code/") || contains(&p.args, b"/claude/versions/") {
        return true;
    }
    let first_two = words(&p.args).take(2).any(|w| base(w) == b"claude");
    first_two
}

/// The shells the script's is_shell names, as data: their names are matched in another process's arguments, and
/// none is ever started here.
const SHELL_NAMES: &[u8] = b"sh bash dash zsh ksh mksh ash";

fn is_shell(pid: i32) -> bool {
    let p = os::proc_info(pid);
    let w = words(&p.args).next().unwrap_or(b"");
    let w = base(w);
    let w = w.strip_prefix(b"-").unwrap_or(w);
    SHELL_NAMES.split(|&c| c == b' ').any(|s| s == w)
}

static PARENT: OnceLock<i32> = OnceLock::new();

/// Fixes the parent as it was at start-up, as the script's $PPID is: main calls this first, so a parent gone since then
/// is looked up as gone (and fails closed) rather than as whatever adopted this process.
pub fn fix_parent() {
    parent();
}

fn parent() -> i32 {
    *PARENT.get_or_init(|| std::os::unix::process::parent_id() as i32)
}

/// A claude process anywhere above this one; a parent that cannot be read counts as one (fail closed).
fn claude_ancestor() -> bool {
    ancestor_with(parent(), is_claude, os::parent_of)
}

/// The walk of claude_ancestor from `p`, with how a process is judged and how its parent is read passed in (the cargo
/// tests give both).
fn ancestor_with(mut p: i32, mut claude: impl FnMut(i32) -> bool, up: impl Fn(i32) -> Option<i32>) -> bool {
    let mut n = 0;
    while p > 1 && n < 100 {
        if claude(p) {
            return true;
        }
        match up(p) {
            Some(q) => p = q,
            None => return true,
        }
        n += 1;
    }
    false
}

/// Claude started this, directly or through shells only (Claude Code runs the helper with /bin/sh), within 4 steps.
fn helper_parent() -> bool {
    let mut p = parent();
    let mut n = 0;
    while p > 1 && n < 4 {
        if is_claude(p) {
            return true;
        }
        if !is_shell(p) {
            return false;
        }
        match os::parent_of(p) {
            Some(q) => p = q,
            None => return false,
        }
        n += 1;
    }
    false
}

pub fn guard_local() -> Res {
    if let Some(v) = session_var(false) {
        return Err(Exit::refused(format!("run this in your own terminal, not inside an agent session ({v} is set)")));
    }
    if claude_ancestor() {
        return Err(Exit::refused("run this in your own terminal, not inside an agent session (a claude process started it)"));
    }
    if !std::io::stdin().is_terminal() {
        return Err(Exit::refused("run this in your own terminal (there is no terminal here)"));
    }
    Ok(())
}

/// An accident guard only: Claude Code gives its key helper no marker; what keeps other keys out is the --helper list.
pub fn guard_helper() -> Res {
    if let Some(v) = session_var(true) {
        return Err(Exit::refused(format!("get answers only Claude Code's key helper, not a tool, hook or MCP server ({v} is set)")));
    }
    if std::io::stdin().is_terminal() || std::io::stdout().is_terminal() || std::io::stderr().is_terminal() {
        return Err(Exit::refused("get answers only Claude Code's key helper; in your own terminal use: ade-secrets copy <name>"));
    }
    if !helper_parent() {
        return Err(Exit::refused("get answers only Claude Code's key helper (claude did not start it)"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_split_as_the_shell_splits_them() {
        let w: Vec<&[u8]> = words(b"  /usr/bin/nice\t/x/claude\n --x  ").collect();
        assert_eq!(w, vec![&b"/usr/bin/nice"[..], b"/x/claude", b"--x"]);
        assert_eq!(base(b"/usr/local/bin/claude"), b"claude");
        assert_eq!(base(b"claude"), b"claude");
    }

    #[test]
    fn an_ancestor_that_cannot_be_read_counts_as_claude() {
        // 500's parent cannot be read (gone, or hidden): fail closed, as the script's empty ps answer does
        assert!(ancestor_with(500, |_| false, |_| None));
        // ... also a few steps up
        assert!(ancestor_with(500, |_| false, |p| if p > 400 { Some(p - 50) } else { None }));
    }

    #[test]
    fn a_walk_that_reaches_pid_1_finds_no_claude() {
        let mut seen = Vec::new();
        let up = |p: i32| Some(if p > 400 { p - 50 } else { 1 });
        assert!(!ancestor_with(500, |p| { seen.push(p); false }, up));
        assert_eq!(seen, vec![500, 450, 400]);
        // ... and claude on the way is found
        assert!(ancestor_with(500, |p| p == 400, up));
    }
}
