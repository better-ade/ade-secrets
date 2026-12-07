# S8: S6's review leftovers: a steady clipboard test, the leg's own bash, two pinned fixes

Status: **Draft** (owner, 2026-12-07: "all recommended", on S6's review; the owner approves this text before it is
built). Depends on S6. Risk: **medium** (tests and the test runner only; no product code changes). Review: the
build's quick review on the smaller model. Verification: `bash tests/run.sh`.

## Today
1. **The clipboard test is flaky on macOS CI.** test_copy waits a fixed 3 s for a 1 s clear. On a busy macOS runner the
   script's clearer (sleep, then `python3` for the digest, then the clear) has run late three times: run 44919470383
   (2026-11-21, `... and clears it after 1 s`), 44977183175 (2026-11-22 on main, `... and wayland clears`) and
   47839938296 (2026-12-07, PR #7, both macOS clears). Each passed on a re-run.

   ```
   tests/test_copy.sh:8-11
   t_tty -- @ copy alpha --for 1
   check "copy --for 1 puts the value on the clipboard" [ "$(clip)" = "$V1" ]
   sleep 3
   check "... and clears it after 1 s" [ -z "$(clip)" ]
   ```
   The same fixed `sleep 3` is at :27-28 (xsel, wayland) and :38-39 (macOS). Line numbers here are at S6's 1cab315.

2. **The test files run on whatever `bash` is first on PATH,** not on the bash running `tests/run.sh`. `/bin/bash
   tests/run.sh` on a Mac with a newer bash on PATH tests the script on bash 5 while its summary line says 3.2.

   ```
   tests/run.sh:30
     out="$(ADE_SECRETS="$3" bash "$2" 2>&1)"; rc=$?
   ```

3. **Two of S6's fixes have no test.** Fix G: `guard::fix_parent()` (src/guard.rs:72-82), called first in main, keeps the
   parent as it was at start-up. Fix I: `export CARGO_TARGET_DIR="$ROOT/target"` (tests/run.sh:8), so the binary
   tested is the one just built. Undoing either fails no check.

## Change
```diff
 tests/lib.sh (new helper)
+# wait_until <seconds> <command...>: true as soon as the command is, polling every 0.2 s; false after <seconds>
+wait_until() { local n=$(($1 * 5)); shift; while [ $n -gt 0 ]; do "$@" && return 0; sleep 0.2; n=$((n - 1)); done; "$@"; }
```
```diff
 tests/test_copy.sh:10-11 (the same change at :27-28 and :38-39)
-sleep 3
-check "... and clears it after 1 s" [ -z "$(clip)" ]
+check "... and clears it after 1 s" wait_until 15 eval '[ -z "$(clip)" ]'
```
The check that the clearer leaves a changed clipboard alone (:12-15) keeps its fixed `sleep 3`: it proves an absence,
so there is nothing to poll for.
```diff
 tests/run.sh:30
-  out="$(ADE_SECRETS="$3" bash "$2" 2>&1)"; rc=$?
+  out="$(ADE_SECRETS="$3" "$BASH" "$2" 2>&1)"; rc=$?
```

## Acceptance criteria (each named by its test)
1. **copy_clears_waits**: each timed-clear check in test_copy polls for up to 15 s instead of sleeping a fixed 3 s; it
   still fails when the clear never comes (shown once by hand with the clear removed, recorded in the PR).
2. **run_uses_own_bash**: a test runs `tests/run.sh`'s `run_file` on a test file that prints its `$BASH_VERSION`, under
   a different bash than the first on PATH, and sees the runner's version.
3. **parent_fixed_at_start**: a cargo test in src/guard.rs shows `parent()` returns the value `fix_parent()` stored,
   also after the parent it read is gone (the race itself needs no hook; the test pins that the value is read once).
4. **target_dir_pinned**: a test reads tests/run.sh and fails unless `CARGO_TARGET_DIR` is exported before its first
   cargo step.

## Not this story
- The schedule `w` in sha256 `compress` is wiped by `w.zeroize()` (S6 fix B) and has no test. A test needs `w` moved
  into the struct: a change to how secrets are wiped, so high risk. Left for the owner to place.
- The terminal vault: checked 2026-12-07 for the echo-off bug S6 fixed in `read_hidden`; it restores the terminal in
  its EXIT trap, after `read`, so it does not have it (bash 3.2 and 5.2, 5 runs each).
