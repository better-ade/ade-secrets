#!/bin/bash
# The suite's own machinery (story S8): tests/lib.sh's wait_until and its use in test_copy, and tests/run.sh. Reads and
# runs no ade-secrets, so it is the same on the script and on the binary. Bash 3.2 compatible.
#   copy_clears_waits: wait_until polls; test_copy's timed-clear checks wait with it, not with a fixed sleep;
#   run_uses_own_bash: run.sh's run_file runs a test file on the bash running run.sh, not the first bash on PATH;
#   target_dir_pinned: run.sh exports CARGO_TARGET_DIR before its first cargo step (S6 fix I).
. "$(dirname "$0")/lib.sh"
t_setup

# ---- copy_clears_waits
s=$SECONDS; wait_until 15 true; rc=$?; d=$((SECONDS - s))
check "copy_clears_waits: wait_until is true at once when the command is" [ "$rc" = 0 -a "$d" -le 1 ]
( sleep 1; : > "$T/ready" ) &
s=$SECONDS; wait_until 15 [ -e "$T/ready" ]; rc=$?; d=$((SECONDS - s)); wait
check "copy_clears_waits: wait_until is true once the command becomes so, before its 15 s are up" [ "$rc" = 0 -a "$d" -lt 15 ]
s=$SECONDS; wait_until 1 false; rc=$?; d=$((SECONDS - s))
check "copy_clears_waits: wait_until is false once its seconds are up" [ "$rc" != 0 -a "$d" -ge 1 ]
C="$TESTS_DIR/test_copy.sh"
# clears: test_copy's timed-clear checks (a check whose description says the clipboard clears). S9's
# script_clearer_survives_hup check is not one: it polls with its own loop first (test_copy.sh, the line above it).
clears="$(grep -E '^[[:space:]]*check "[^"]*(clears|timed clear)' "$C" | grep -v 'script_clearer_survives_hup')"
check "copy_clears_waits: test_copy's 3 timed-clear checks each poll with wait_until 15" \
  eval '[ "$(printf "%s\n" "$clears" | grep -c .)" = 3 ] && [ "$(printf "%s\n" "$clears" | grep -c " wait_until 15 ")" = 3 ]'
slept="$(awk '/^[[:space:]]*check "[^"]*(clears|timed clear)/ && prev ~ /^[[:space:]]*sleep / { print } { prev = $0 }' "$C")"
check "copy_clears_waits: no timed-clear check in test_copy comes right after a fixed sleep" [ -z "$slept" ]
kept="$(awk '/check "copy leaves the clipboard alone when it changed since"/ { print prev } { prev = $0 }' "$C")"
check "copy_clears_waits: the check that a changed clipboard is left alone keeps its fixed sleep 3 (an absence)" [ "$kept" = "sleep 3" ]

# ---- run_uses_own_bash: run.sh's run_file, taken from run.sh, under a fake bash first on PATH
RUN_FILE="$(sed -n '/^run_file() {$/,/^}$/p' "$TESTS_DIR/run.sh")"
mkdir -p "$T/path"
printf '#!/bin/sh\necho "FAKE-BASH ran $*"\n' > "$T/path/bash"; chmod +x "$T/path/bash"
printf 'echo "ok - tiny: bash $BASH_VERSION"\n' > "$T/tiny.sh"
got="$(files=0 checks=0 bad=0 failed=0; PATH="$T/path:$PATH"; eval "$RUN_FILE" && run_file tiny "$T/tiny.sh" "" 2>&1)"
check "run_uses_own_bash: the fake bash is the first bash on PATH" [ "$(PATH="$T/path:$PATH" command -v bash)" = "$T/path/bash" ]
check "run_uses_own_bash: run_file runs a test file on the runner's bash, not the first bash on PATH" \
  eval '[ -n "$RUN_FILE" ] && has "$got" "ok - tiny: bash $BASH_VERSION" && hasnt "$got" FAKE-BASH && hasnt "$got" FAIL'
[ -n "$RUN_FILE" ] && has "$got" "ok - tiny: bash $BASH_VERSION" || printf '%s\n' "$got" | sed 's/^/    # /'

# ---- target_dir_pinned
# pinned <run.sh>: a top-level `export CARGO_TARGET_DIR=<value>` comes before the first line that runs cargo (comments
# left out)
pinned() {
  awk '
    { line = $0; sub(/^[[:space:]]*#.*/, "", line); sub(/[[:space:]]+#.*/, "", line) }
    !ex && line ~ "^export[[:space:]]+CARGO_TARGET_DIR=[^[:space:]]" { ex = NR }
    !cg && line ~ "(^|[^A-Za-z0-9_./-])cargo([[:space:]]|$)" { cg = NR }
    END { exit !(ex && cg && ex < cg) }' "$1"
}
GOOD='export CARGO_TARGET_DIR="$ROOT/target"   # the binary tested is the one just built
build "cargo test --locked" always cargo test --locked'
printf '%s\n' "# cargo builds first" "$GOOD" > "$T/run.sh"
check "target_dir_pinned: the reader passes an export before the first cargo step" pinned "$T/run.sh"
for bad in 'no export|build "cargo test" always cargo test --locked' \
  'export after the cargo step|build "cargo test" always cargo test --locked\nexport CARGO_TARGET_DIR="$ROOT/target"' \
  'export in a comment|# export CARGO_TARGET_DIR="$ROOT/target"\nbuild "cargo test" always cargo test --locked' \
  'set, not exported|CARGO_TARGET_DIR="$ROOT/target"\nbuild "cargo test" always cargo test --locked' \
  'export of nothing|export CARGO_TARGET_DIR=\nbuild "cargo test" always cargo test --locked' \
  'export in a function|f() {\n  export CARGO_TARGET_DIR="$ROOT/target"\n}\nbuild "cargo test" always cargo test --locked' \
  'no cargo step|export CARGO_TARGET_DIR="$ROOT/target"'; do
  printf '%b\n' "${bad#*|}" > "$T/run.sh"
  check "target_dir_pinned: the reader catches a run.sh with ${bad%%|*}" eval '! pinned "$T/run.sh"'
done
check "target_dir_pinned: tests/run.sh exports CARGO_TARGET_DIR before its first cargo step" pinned "$TESTS_DIR/run.sh"
t_done
