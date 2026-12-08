#!/bin/bash
# The verification command (docs/stories, CI): macOS bash 3.2 and Linux bash 5. It builds the Rust port first (cargo
# test, clippy, the release build; all --locked), then runs every tests/test_*.sh on the script (bin/ade-secrets) and
# again on the binary (target/release/ade-secrets, through ADE_SECRETS; story S6), then tests/test_rust.sh once.
# Each test file prints "ok"/"not ok" lines; this exits non-zero when a build step or any file fails.
cd "$(dirname "$0")" || exit 1
ROOT="$(cd .. && pwd)"
export CARGO_TARGET_DIR="$ROOT/target"   # the binary tested is the one just built, whatever a cargo config says
BINARY="$ROOT/target/release/ade-secrets"
files=0 failed=0 checks=0 bad=0 built=1

# build <label> <show: always|failure> <command...>: one cargo step, counted as a check
build() {
  local what="$1" show="$2" out rc; shift 2
  out="$(cd "$ROOT" && "$@" 2>&1)"; rc=$?
  checks=$((checks + 1))
  if [ $rc -eq 0 ]; then
    [ "$show" = always ] && printf '%s\n' "$out"
    echo "ok - build: $what"
  else
    printf '%s\n' "$out"
    echo "not ok - build: $what (exit $rc)"
    bad=$((bad + 1)); failed=$((failed + 1)); built=0
  fi
}
# run_file <on> <test file> [ADE_SECRETS]: one test file; an empty ADE_SECRETS runs it on the script
run_file() {
  local out rc n m
  files=$((files + 1))
  out="$(ADE_SECRETS="$3" "$BASH" "$2" 2>&1)"; rc=$?
  printf '%s\n' "$out"
  n=$(printf '%s\n' "$out" | grep -c '^ok - ')
  m=$(printf '%s\n' "$out" | grep -c '^not ok - ')
  checks=$((checks + n + m)); bad=$((bad + m))
  if [ $rc -ne 0 ] || [ "$m" -ne 0 ] || [ "$n" -eq 0 ]; then failed=$((failed + 1)); echo "FAIL $2 on the $1 (exit $rc)"; fi
}

build "cargo test --locked" always cargo test --locked
build "cargo clippy --locked --all-targets -- -D warnings" failure cargo clippy --locked --all-targets -- -D warnings
build "cargo build --release --locked" failure cargo build --release --locked
echo "# the suite on the script: bin/ade-secrets"
for t in test_*.sh; do
  [ -e "$t" ] && [ "$t" != test_rust.sh ] && run_file script "$t" ""
done
if [ $built = 1 ] && [ -x "$BINARY" ]; then
  echo "# the suite on the binary: target/release/ade-secrets"
  for t in test_*.sh; do
    [ -e "$t" ] && [ "$t" != test_rust.sh ] && run_file binary "$t" "$BINARY"
  done
  echo "# the Rust port beside the script"
  [ -e test_rust.sh ] && run_file "script and the binary" test_rust.sh ""
else
  echo "not ok - the binary was not built, so the suite did not run on it"
  checks=$((checks + 1)); bad=$((bad + 1)); failed=$((failed + 1))
fi
echo "# $files test files, $checks checks, $bad failed; bash $BASH_VERSION on $(uname -s)"
[ $failed -eq 0 ] && [ $files -gt 0 ] && echo ok
[ $failed -eq 0 ] && [ $files -gt 0 ]
