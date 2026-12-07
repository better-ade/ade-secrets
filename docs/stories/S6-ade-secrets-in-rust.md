# S6: ade-secrets in Rust, checked by the suite

Status: **Approved** (owner, 2026-12-06, on the reviewed story: "Approve both", "Port v1 first"; earlier: "let's rewrote the ade-secrets to rust then";
"rust: speed and safety"; on review: split the port from the release, and `tests/run.sh` builds the binary). Risk:
**high** (secrets, the key helper's agent guard). Review: the build's thorough review plus one adversarial pass on the
stronger model; at most one fix round. Verification: `bash tests/run.sh` (unchanged; it now builds the binary first).
Order: before contract v2 (S3, S4), which are then built in Rust. Shipping the binary is S5's job (see "After").

## Today
`bin/ade-secrets` (548 lines) and `lib/vault.sh` (286 lines, the `vault` command) are bash. They store values in the
macOS Keychain (`security`), `pass` or `age`. The 15 test files in `tests/` (about 1,300 lines with their helpers and
fakes) run the script as a black box, with fakes for `security`, `pass`, `age`, the clipboards and `claude`. The agent
guard is tested with real processes started by the fake `claude`: the guards call `/bin/ps` by path, so there is no
fake `ps`. The path is fixed in `tests/lib.sh:9`: `BIN="$ROOT/bin/ade-secrets"`.

The hot path: Claude Code's key helper runs `get` for every session.

`bin/ade-secrets:528-537`
```bash
cmd_get() {
  [ $# -eq 1 ] || die 2 "usage: ade-secrets get <name>"
  local name="$1" line; valid_name "$name"
  line="$(meta_line "$name" "$STORE")" || die 1 "no entry named $name in the $STORE store"
  [ "$(meta_field "$line" 7)" = yes ] || refuse "$name is not enabled for the key helper (in your terminal: ade-secrets set $name --helper)"
  [ "$STORE" != age ] || die 5 "the age store asks for its passphrase on every read, so it cannot serve the key helper; keep helper keys in the Keychain or pass"
  VAL="$(get_value "$name")" || die 1 "could not read $name"
  [ -n "$VAL" ] || die 1 "could not read $name"
  printf '%s\n' "$VAL"; VAL=""
}
```
`VAL=""` is the only wipe bash can do: the value stays in freed memory and passes through `$(...)` subshells. Each
`get` also runs `/bin/ps` up to three times for each parent process it checks (`bin/ade-secrets:87-120`).

## The change
A Rust program built from `src/` with the same commands (`vault` included), flags, messages, output and exit codes as
the script: `docs/contract.md` v1. People keep running the script until S5 ships the binary; here it is built and
tested beside it.

- **The suite is the spec.** `tests/run.sh` runs `cargo test`, `cargo clippy -- -D warnings` and
  `cargo build --release --locked`, then the suite twice: on the script and on `target/release/ade-secrets`
  (`tests/lib.sh`: `BIN="${ADE_SECRETS:-$ROOT/bin/ade-secrets}"`). The three checks that read the script's text
  (`tests/test_hardening.sh:72`, `:73`, `tests/test_startup.sh:34`) run for the script only; `no_shell` covers the binary.
  So do the 16 checks that start it as `bash ade-secrets` (`tests/test_startup.sh:17-19`, `:22-23`, `:32-33`;
  `tests/test_hardening.sh:66-67`): bash will not run a binary (exit 126), and the binary has no "started by
  bash" path. Its own start-up check stays tested on both. (Owner, 2026-12-07: "1A".)
- **Same tools.** It runs `security`, `pass` and `age` as the script does, so the fakes work unchanged.
- **Values are bytes in wiped buffers.** Every value is a `Zeroizing<Vec<u8>>`, never a `String` (a value need not be
  UTF-8). A child's output is read into a buffer sized before the read, so it never grows and leaves no copies.
  Trailing newlines are trimmed as `$(...)` trims them. Output is one write to an unbuffered stdout. `main` returns an
  `ExitCode` and `std::process::exit` is never called, so every buffer is dropped; panics unwind (the default).
- **No shell.** Arguments go straight to `Command`, never through `sh -c`, with one exception: the vault's live test
  runs the user's own line as `/bin/sh -c`, as the script does, after the vault shows it and asks y/N (a live test
  needs `$(cat)` and quotes, as in `curl -H "Authorization: Bearer $(cat)"`). (Owner, 2026-12-07: "2B".) The start-up check stays: exit 3 on
  `BASH_FUNC_*`, `BASH_ENV`, `ENV`, `SHELLOPTS` or `BASHOPTS`, because `pass` is a bash script.
- **The agent guard keeps its rules** (`bin/ade-secrets:76-120`): the same session variables; `is_claude` matches the
  command name, then the arguments (`@anthropic-ai/claude-code/`, `/claude/versions/`, `claude` as the first or
  second word); `helper_parent` allows only shells in between, at most 4 steps; `claude_ancestor` walks at most 100
  steps, and an unreadable process table counts as claude. Parents are read from `/proc` on Linux and `sysctl` on
  macOS, not from `ps`.
- **Unsafe code in one file.** `#![deny(unsafe_code)]` on the crate, `#[allow(unsafe_code)]` only in `src/os.rs`:
  `sysctl`, the terminal (hidden prompts), the unbuffered stdout, and the default `SIGPIPE`, so a closed pipe ends the
  binary as it ends the script. A hidden prompt puts the terminal back on drop and on Ctrl-C (exit 130), as the
  script's trap does.
- **Two crates:** `zeroize` and `libc`. `Cargo.lock` is committed and every build is `--locked`.
- **Speed.** One process per `get` instead of the script's `ps`, `awk`, `cut` and `stat` calls.

The Rust version of `get`, in the same shape:
```rust
fn cmd_get(args: &[String], st: &Store) -> Result<(), Exit> {
    let [name] = args else { return Err(Exit::usage("usage: ade-secrets get <name>")) };
    valid_name(name)?;
    let line = st.meta_line(name).ok_or_else(|| Exit::failed(format!("no entry named {name} in the {} store", st.kind)))?;
    if !line.helper { return Err(Exit::refused(format!("{name} is not enabled for the key helper (in your terminal: ade-secrets set {name} --helper)"))); }
    if st.kind == Kind::Age { return Err(Exit::locked("the age store asks for its passphrase on every read, so it cannot serve the key helper; keep helper keys in the Keychain or pass")); }
    let val: Zeroizing<Vec<u8>> = st.get_value(name)?;   // sized before the read, newlines trimmed, wiped on drop
    if val.is_empty() { return Err(Exit::failed(format!("could not read {name}"))); }
    os::write_out(&[&val, b"\n"])                         // one unbuffered write; no copy of the value
}
```

## Acceptance criteria (each named by its test)
1. **suite_on_binary**: `bash tests/run.sh` builds the binary and passes all 15 test files on the script and on the
   binary. The tests change only in `BIN` and in running the three script-text checks and the 16 `bash ade-secrets`
   start-up checks for the script only. New checks go in a new test file.
2. **no_shell**: a test fails if `src/` contains `sh -c`, `bash -c`, `Command::new("sh")`, `Command::new("bash")` or
   runs `ps`, other than the vault's live test in `src/vault.rs` (one `/bin/sh -c` call, the user's confirmed line).
3. **unsafe_in_os**: a test fails if `unsafe` appears outside `src/os.rs`, or if `src/` calls `process::exit`.
4. **zeroized**: in `cargo test`, `get_value` returns `Zeroizing<Vec<u8>>` (checked at compile time), and a test-only
   drop hook shows the value is dropped on success and on each error exit of `get`.
5. **bytes_and_newlines**: a value with bytes that are not UTF-8, and one with trailing newlines, read back from the
   binary as they do from the script.
6. **prompt_restored**: Ctrl-C at a hidden prompt (`tests/pty_run.py`) exits 130 with echo back on, for both.
7. **get_fast**: a test times 20 `get` runs on the Keychain fake; the binary's median is below the script's. Both
   medians go in the PR.
8. **two_crates**: `Cargo.toml` depends on `zeroize` and `libc` only, and `Cargo.lock` is committed.

## After (not this story)
- S5 ships the binary: four builds (macOS arm64 and x86_64, Linux x86_64 and arm64) as release files with their
  sha256 in `release.json`. The shared release workflow attaches files from one runner, so the builds need their own
  jobs. Also in S5: the README install line (today `git clone`), what an existing clone gets on `git pull`, the
  rewrite of contract.md's "Start-up" text (it describes bash; the behaviour stays), and removing the script.
- S3 and S4 (contract v2) are built in Rust.

## Out of scope
Release files, install and upgrade (S5); contract v2 (S3, S4); new commands or stores; the terminal vault's design
(S2); the Keychain API in place of `security` (the fakes would stop working); any hub change.
