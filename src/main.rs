//! ade-secrets: a local-only key store (the macOS Keychain, pass, an age-encrypted file store, or 1Password through
//! its op command) for ADE.
//! It refuses inside an agent session (an accident guard, not a boundary); `get` serves Claude Code's key helper, and
//! only entries the user enabled for it (`set --helper`). Values travel on stdin and pipes only: never in an argument,
//! the environment, a log, the screen or a file outside the store. The same contract as `bin/ade-secrets` v1
//! (docs/contract.md): commands, flags, messages, exit codes, files.
//! Only os.rs may hold unsafe_code; the deny below covers every other file.
#![deny(unsafe_code)]

mod clip;
mod cmd;
mod exit;
mod guard;
mod meta;
mod op;
mod os;
mod run;
mod sha256;
mod store;
mod tty;
mod vault;

use exit::{Exit, Res};
use std::io::Write;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::process::ExitCode;
use store::{ensure_home, pick_store, private_dir, private_meta, Home};

const VERSION: &str = include_str!("../VERSION");

/// Start-up check (docs/contract.md, "Start-up"): an exported function, BASH_ENV, ENV, SHELLOPTS or BASHOPTS is
/// refused, as pass (a bash script) and any other shell child would read them. Decided from the names alone.
fn startup_check() -> Res {
    let bad: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k)
        .filter(|k| {
            let k = k.as_bytes();
            k.starts_with(b"BASH_FUNC_") || matches!(k, b"BASH_ENV" | b"ENV" | b"SHELLOPTS" | b"BASHOPTS")
        })
        .map(|k| String::from_utf8_lossy(k.as_bytes()).into_owned())
        .collect();
    if bad.is_empty() {
        return Ok(());
    }
    let mut names = String::new();
    for n in bad {
        names.push(' ');
        names.push_str(&n);
    }
    Err(Exit::refused(format!(
        "the environment carries{names} (an exported function, BASH_ENV, ENV, SHELLOPTS or BASHOPTS could see a value); start it without them, e.g. env -u NAME ade-secrets ..."
    )))
}

fn dispatch(argv: Vec<Vec<u8>>) -> Res {
    startup_check()?;
    os::umask_private();
    let mut it = argv.into_iter().skip(1);
    let cmd = it.next().unwrap_or_else(|| b"help".to_vec());
    let args: Vec<Vec<u8>> = it.collect();
    let home = Home::from_env();
    match cmd.as_slice() {
        b"help" | b"-h" | b"--help" => {
            let _ = os::write_out(&[cmd::USAGE.as_bytes(), b"\n"]);
            Ok(())
        }
        b"version" | b"--version" => {
            let _ = os::write_out(&[VERSION.as_bytes()]);
            Ok(())
        }
        b"get" | b"helper" => {
            guard::guard_helper()?;
            private_dir(&home.dir, false)?;
            private_meta(&home.meta)?;
            let st = pick_store(&home, true)?;
            cmd::cmd_get(&args, &st)
        }
        b"store" => {
            guard::guard_local()?;
            ensure_home(&home)?;
            cmd::cmd_store(&args, &home)
        }
        b"list" | b"set" | b"copy" | b"forget" | b"lock" | b"unlock" | b"status" => {
            guard::guard_local()?;
            ensure_home(&home)?;
            let mut st = pick_store(&home, false)?;
            match cmd.as_slice() {
                b"list" => cmd::cmd_list(&args, &st),
                b"set" => cmd::cmd_set(&args, &mut st),
                b"copy" => cmd::cmd_copy(&args, &mut st),
                b"forget" => cmd::cmd_forget(&args, &st),
                b"lock" => cmd::cmd_lock(&st),
                b"unlock" => cmd::cmd_unlock(&mut st),
                _ => cmd::cmd_status(&st),
            }
        }
        b"vault" => {
            guard::guard_local()?;
            ensure_home(&home)?;
            let st = pick_store(&home, true)?;
            vault::cmd_vault(&args, st)
        }
        _ => {
            guard::guard_local()?;
            Err(cmd::usage())
        }
    }
}

fn main() -> ExitCode {
    guard::fix_parent(); // first: the parent as it was at start-up, as the script's $PPID
    os::sigpipe_default();
    let argv: Vec<Vec<u8>> = std::env::args_os().map(OsStringExt::into_vec).collect();
    let code = match dispatch(argv) {
        Ok(()) => 0,
        Err(e) => {
            if let Some(job) = e.clearer {
                // the forked clearer: everything the command held is dropped (and wiped) by now
                job.run();
                return ExitCode::SUCCESS;
            }
            if let Some(m) = e.msg {
                let _ = std::io::stderr().write_all(format!("ade-secrets: {m}\n").as_bytes());
            }
            e.code
        }
    };
    os::drain_terminal_output();
    ExitCode::from(code)
}
