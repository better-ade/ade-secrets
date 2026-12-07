//! How a command ends (the script's `die` and `refuse`), and its messages (`say`).

use std::cell::RefCell;
use std::io::Write;

/// The script's exit codes: 1 failed, 2 usage, 3 refused, 4 no clipboard, 5 locked, 130 interrupted.
pub struct Exit {
    /// set in the forked clipboard clearer only: its job, run in main once everything else is dropped
    pub clearer: Option<crate::clip::Clearer>,
    pub code: u8,
    /// printed as `ade-secrets: <msg>` on stderr
    pub msg: Option<String>,
    /// ends the whole process, not just a vault action: Ctrl-C (130), or the clipboard clearer when it is done
    pub whole: bool,
}

impl Exit {
    fn new(code: u8, m: String) -> Exit {
        Exit { clearer: None, code, msg: Some(m), whole: false }
    }
    pub fn failed(m: impl Into<String>) -> Exit {
        Exit::new(1, m.into())
    }
    pub fn usage(m: impl Into<String>) -> Exit {
        Exit::new(2, m.into())
    }
    pub fn refused(m: impl Into<String>) -> Exit {
        Exit::new(3, format!("refused: {}", m.into()))
    }
    pub fn no_clipboard(m: impl Into<String>) -> Exit {
        Exit::new(4, m.into())
    }
    pub fn locked(m: impl Into<String>) -> Exit {
        Exit::new(5, m.into())
    }
    /// Ctrl-C, TERM or HUP where the script traps them: `exit 130`, no message
    pub fn interrupted() -> Exit {
        Exit { clearer: None, code: 130, msg: None, whole: true }
    }
    /// the forked clipboard clearer: silent, and out through main (so its buffers are dropped) to run its job there
    pub fn clearer(job: crate::clip::Clearer) -> Exit {
        Exit { clearer: Some(job), code: 0, msg: None, whole: true }
    }
}

pub type Res<T = ()> = Result<T, Exit>;

thread_local! {
    /// While a vault action runs, its messages are kept here instead of going to stderr (the script's v_act).
    static CAPTURE: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// `say`: one message on stderr, `ade-secrets: <msg>` (or the vault action's status line).
pub fn say(m: &str) {
    let kept = CAPTURE.with(|c| match c.borrow_mut().as_mut() {
        Some(last) => {
            *last = m.to_string();
            true
        }
        None => false,
    });
    if !kept {
        let _ = std::io::stderr().write_all(format!("ade-secrets: {m}\n").as_bytes());
    }
}

/// True while a vault action runs: children's stderr goes nowhere, as the action's stderr is not the screen.
pub fn capturing() -> bool {
    CAPTURE.with(|c| c.borrow().is_some())
}

/// Run `f` with its messages kept; returns its result and its last message.
pub fn captured<T>(f: impl FnOnce() -> T) -> (T, String) {
    let before = CAPTURE.with(|c| c.borrow_mut().replace(String::new()));
    let r = f();
    let last = CAPTURE.with(|c| std::mem::replace(&mut *c.borrow_mut(), before)).unwrap_or_default();
    (r, last)
}
