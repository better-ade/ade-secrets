# S9: the clipboard clearer outlives a hang-up that comes as copy exits

Status: **Approved** (owner, 2026-12-07: "approve s9", on the cause S8's fix round found). Comes before S8: S8 rebases
onto it once it merges.
Risk: **high** (a secret can stay on the clipboard; the fix changes signal handling). Review: the build's thorough
review plus one adversarial pass, on the stronger model; at most one fix round. Verification: `bash tests/run.sh`.

## Today
`copy` puts the value on the clipboard, starts a clearer in the background and returns. The clearer ignores SIGHUP only
once its own first command runs, after the fork. If the terminal hangs up in that gap (a terminal that closes as `copy`
returns: `ade-secrets copy x; exit`, an ssh session ending, a terminal run with a command), the kernel's SIGHUP to the
foreground group kills the clearer, and the value stays on the clipboard.

The script:
```
bin/ade-secrets:372-376
# start_clearer <digest> <seconds>: clear the clipboard later, only if it still holds what was copied
start_clearer() {
  ( trap '' HUP; exec </dev/null >/dev/null 2>&1; sleep "$2"
    [ "$(clip_get | digest)" = "$1" ] && clip_clear ) &
}
```
The binary: the forked child unwinds to main, and only `Clearer::run` calls `os::become_background()`, which ignores
SIGHUP.
```
src/clip.rs:159-164
pub fn start_clearer(clip: Clip, digest: String, secs: u64) -> Res {
    match os::fork() {
        Ok(os::Fork::Child) => Err(Exit::clearer(Clearer { clip, digest, secs })),
        Ok(os::Fork::Parent) | Err(_) => Ok(()),
    }
}
```

Evidence (S8's fix round, 2026-12-07, scratch copies with the fake clipboard tools only):
- `tests/pty_run.py`'s session leader exits as soon as the command ends; the kernel then hangs up the foreground group,
  clearer included. A `sleep 0.3` before the clearer's own trap: 0 of 10 clearers cleared (bash 3.2 and 5); with `trap
  '' HUP` set before the fork and the same delay: 10 of 10.
- Unchanged script: 299 of 300 clearers survived; HUP ignored before the fork: 300 of 300.
- macOS CI on PR #9, run 47849636654: a different timed-clear check fails each run, after the full 15 s poll (xsel and
  macOS this run; xclip and wayland passed). The binary pass lost one too (S6's gate log, `... and xsel clears`).

## Change
1. The script ignores HUP before the fork and puts the default back after it. Nothing traps HUP while `copy` runs
   (the HUP traps at :61 and :415 belong to other commands), so `trap - HUP` restores what was there.
```diff
 # start_clearer <digest> <seconds>: clear the clipboard later, only if it still holds what was copied
+# HUP is ignored before the fork, so the clearer starts with it ignored: a terminal that closes as copy exits
+# cannot kill it before its own trap runs
 start_clearer() {
+  trap '' HUP
   ( trap '' HUP; exec </dev/null >/dev/null 2>&1; sleep "$2"
     [ "$(clip_get | digest)" = "$1" ] && clip_clear ) &
+  trap - HUP
 }
```
2. The binary: a guard in `src/os.rs` (before `fork`, using the existing `set_action` and `restore_action`) that
   ignores SIGHUP while it lives and puts the old action back on drop. `start_clearer` holds it across the fork; the
   child forgets it, so unwinding to main cannot turn HUP back on.
```diff
+/// While it lives, SIGHUP is ignored: a copy forked meanwhile starts with it ignored (the script's `trap '' HUP`
+/// before `( ... ) &`).
+pub struct NoHup(libc::sigaction);
+
+impl NoHup {
+    pub fn new() -> NoHup {
+        NoHup(set_action(libc::SIGHUP, libc::SIG_IGN))
+    }
+}
+
+impl Drop for NoHup {
+    fn drop(&mut self) {
+        restore_action(libc::SIGHUP, &self.0);
+    }
+}
```
```diff
 pub fn start_clearer(clip: Clip, digest: String, secs: u64) -> Res {
+    let hup = os::NoHup::new(); // the copy starts with HUP ignored: no gap before become_background
     match os::fork() {
-        Ok(os::Fork::Child) => Err(Exit::clearer(Clearer { clip, digest, secs })),
-        Ok(os::Fork::Parent) | Err(_) => Ok(()),
+        Ok(os::Fork::Child) => {
+            std::mem::forget(hup); // unwinding must not put HUP back in the copy
+            Err(Exit::clearer(Clearer { clip, digest, secs }))
+        }
+        Ok(os::Fork::Parent) | Err(_) => Ok(()), // hup drops: the parent's HUP is as it was
     }
 }
```
3. Nothing else in the child may put HUP back between the fork and `become_background`. The vault's `os::Catch`
   (src/vault.rs:532) is alive when Enter copies an entry (src/vault.rs:594-597): the clearer's whole-process exit
   unwinds out of `cmd_vault`, and `Catch`'s drop restores the old HUP action (the default) in the child before
   `become_background` (found by the build, 2026-12-07). Owner's choice, 2026-12-07 ("option 1"): a `Catch` restores
   only in the process that made it, as `Screen` (src/vault.rs:146) and `ClearOnDrop` (src/clip.rs:181) already do.
```
src/os.rs:216-232
/// While it lives, INT, TERM and HUP set `caught()` and interrupt a blocked read, instead of ending the process.
pub struct Catch(Vec<(libc::c_int, libc::sigaction)>);
...
impl Drop for Catch {
    fn drop(&mut self) {
        for (s, old) in self.0.iter().rev() {
            restore_action(*s, old);
        }
    }
}
```
```diff
-/// While it lives, INT, TERM and HUP set `caught()` and interrupt a blocked read, instead of ending the process.
-pub struct Catch(Vec<(libc::c_int, libc::sigaction)>);
+/// While it lives, INT, TERM and HUP set `caught()` and interrupt a blocked read, instead of ending the process. The
+/// old actions come back in the process that made it only: a clearer forked meanwhile keeps HUP ignored.
+pub struct Catch(Vec<(libc::c_int, libc::sigaction)>, u32);
 ...
-        Catch([libc::SIGINT, libc::SIGTERM, libc::SIGHUP].iter().map(|&s| (s, set_action(s, h))).collect())
+        Catch([libc::SIGINT, libc::SIGTERM, libc::SIGHUP].iter().map(|&s| (s, set_action(s, h))).collect(), std::process::id())
 ...
     fn drop(&mut self) {
+        if std::process::id() != self.1 {
+            return; // the forked clearer: become_background sets its signals
+        }
         for (s, old) in self.0.iter().rev() {
```
   In the child, INT and TERM then keep the flag-only handler until `become_background` resets them. The other
   `Catch`es (src/cmd.rs:256, src/tty.rs:118) are never alive at the fork. The script's vault traps HUP
   (lib/vault.sh:113, :250), but `v_act` runs each action in a subshell (lib/vault.sh:97-99), where bash drops that
   trap, so `trap - HUP` in `start_clearer` puts back what the subshell had.
4. Known and accepted: a HUP that reaches the parent while `NoHup` is alive is lost. `copy` exits next anyway; the
   vault ends on its next read from the dead terminal.

## Acceptance criteria (each named by its test)
1. **script_clearer_survives_hup**: a test in `tests/test_copy.sh` holds the script's clearer 0.5 s inside the gap
   (a shell function named `trap` that sleeps, then calls `builtin trap`), runs `start_clearer` (taken from
   `bin/ade-secrets` with `sed`) under `tests/pty_run.py`, and sees the clear come. It fails on today's script (shown
   once by hand, recorded in the PR) and passes with the fix, on the leg's bash. It polls on its own: S8's `wait_until`
   is not on main yet.
2. **binary_clearer_starts_with_hup_ignored**: a cargo test sets SIGHUP to SIG_DFL, calls `start_clearer`; the child,
   before anything else, reads its SIGHUP action, writes `ign` or `dfl` to a temp file and `_exit`s (no clipboard tool
   runs). The parent sees `ign`, and its own SIGHUP is SIG_DFL again. It fails without the guard (shown once by hand).
3. **binary_parent_hup_kept**: the same with a HUP handler set before the call (as an `os::Catch` would): after
   `start_clearer` returns in the parent, the handler is still the one set.
4. **binary_clearer_keeps_hup_ignored_through_a_catch**: an `os::Catch` is alive across `start_clearer`; the child
   drops it (as the vault's unwinding does), then reads its SIGHUP action and sees `ign`. The parent's Catch still
   restores its old actions when dropped. It fails with only change 2 (shown once by hand).
5. The timed-clear checks in `tests/test_copy.sh` still pass on both passes (script and binary).

## Not this story
- Keeping `tests/pty_run.py`'s session leader alive after the command exits: it would hide this bug, not fix it.
- S8's changes (the polled clears, the runner's own bash, the two pinned fixes): S8 rebases onto this once it merges.
- Any other signal: INT, QUIT, TERM and ^Z in the clearer stay as `become_background` sets them.
