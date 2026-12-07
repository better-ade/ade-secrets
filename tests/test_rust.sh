#!/bin/bash
# The Rust port (story S6): checks of the source and of the binary beside the script. tests/run.sh runs this once,
# after cargo has built target/release/ade-secrets and the suite has run on both. Bash 3.2 compatible.
#   no_shell, unsafe_in_os, two_crates: read src/, Cargo.toml and Cargo.lock (each scanner is first shown to catch a
#     planted fault, so a scanner that matches nothing cannot pass);
#   bytes_and_newlines, prompt_restored, get_fast: run the script and the binary on the same fakes and compare.
. "$(dirname "$0")/lib.sh"
SCRIPT="$ROOT/bin/ade-secrets"
export CARGO_TARGET_DIR="$ROOT/target"   # where tests/run.sh builds, whatever a cargo config says
BINARY="$ROOT/target/release/ade-secrets"
SRC="$ROOT/src"
label() { if [ "$1" = "$SCRIPT" ]; then echo script; else echo binary; fi; }

# ---- no_shell: arguments go straight to Command; the one shell is the vault's live test, in src/vault.rs
ALLOWED_SHELL='Command::new("/bin/sh").arg("-c")'
# shell_hits <dir>: every line of <dir>/*.rs that names a shell, ps, env, script or perl, or passes -c; the vault's
# live test (one line
# in vault.rs holding ALLOWED_SHELL) is left out once
shell_hits() {
  local d="$1"
  grep -rnE --include='*.rs' \
    -e '(ba|da|z|k|mk|a|c|tc|fi)?sh[[:space:]]+-c' -e '"-c"' -e '"SHELL"' \
    -e '"(/usr)?(/bin/)?(ba|da|z|k|mk|a|c|tc|fi)?sh"' -e '"(/usr)?(/bin/)?ps"' -e '(^|[^A-Za-z0-9_])ps[[:space:]]+-' \
    -e '"(/usr)?(/bin/)?(env|script|perl)"' "$d" |
    awk -v vf="$d/vault.rs:" -v allow="$ALLOWED_SHELL" '
      !used && index($0, vf) == 1 && index($0, allow) > 0 { used = 1; next }
      { print }'
}
F="$(mktemp -d "${TMPDIR:-/tmp}/ade-secrets-rust.XXXXXX")" && F="$(cd "$F" && pwd -P)" || exit 1
trap 'rm -rf "$F"' EXIT
plant() { # plant <file> <line>: a fixture src/ holding the vault's live test and one planted line
  rm -rf "$F/src"; mkdir -p "$F/src"
  printf '    let c = %s.arg(line);\n' "$ALLOWED_SHELL" > "$F/src/vault.rs"
  printf '%s\n' "$2" >> "$F/src/$1"
}
plant main.rs 'fn main() {}'
check "no_shell: the scanner passes a src/ whose only shell is the vault's live test" [ -z "$(shell_hits "$F/src")" ]
for bad in 'main.rs|Command::new("sh").arg("-c").arg(x)' 'main.rs|Command::new("bash")' 'cmd.rs|Command::new( "/bin/zsh" )' \
  'guard.rs|Command::new("/bin/ps").args(["-o", "ppid="])' 'guard.rs|Command::new("ps")' 'guard.rs|// ps -o comm=' \
  'cmd.rs|.args(["-c", line])' 'cmd.rs|// runs bash -c here' 'cmd.rs|env::var_os("SHELL")' \
  'cmd.rs|let c = Command::new("/bin/sh").arg("-c").arg(line);' "vault.rs|    let d = $ALLOWED_SHELL.arg(other);" \
  'cmd.rs|Command::new("csh")' 'cmd.rs|Command::new("/bin/tcsh")' 'cmd.rs|Command::new("fish").arg(line)' \
  'cmd.rs|Command::new("env")' 'cmd.rs|Command::new("/usr/bin/env").arg(x)' \
  'cmd.rs|Command::new("script").args(["-q", "/dev/null"])' 'cmd.rs|Command::new("perl")' \
  'cmd.rs|Command::new("/usr/bin/perl")'; do
  plant "${bad%%|*}" "${bad#*|}"
  check "no_shell: the scanner catches a planted ${bad#*|} in ${bad%%|*}" [ -n "$(shell_hits "$F/src")" ]
done
hits="$(shell_hits "$SRC")"
check "no_shell: src/ starts no shell and no ps, except the vault's live test in src/vault.rs" eval '[ -d "$SRC" ] && [ -z "$hits" ]'
[ -z "$hits" ] || printf '%s\n' "$hits" | sed 's/^/    # /'
check "no_shell: the live test is the one /bin/sh -c, in src/vault.rs" eval '[ "$(grep -rlF --include="*.rs" "$ALLOWED_SHELL" "$SRC" | tr "\n" " ")" = "$SRC/vault.rs " ] && [ "$(grep -cF "$ALLOWED_SHELL" "$SRC/vault.rs")" = 1 ]'

# ---- unsafe_in_os: unsafe code only in src/os.rs; nothing calls process::exit
# unsafe_hits <dir>: unsafe or allow(unsafe_code) outside os.rs, any process::exit, process::abort or libc::_exit (each
# ends the process without dropping, so without wiping), or a main.rs without the deny
unsafe_hits() {
  local d="$1"
  grep -rnE --include='*.rs' -e '(^|[^A-Za-z0-9_])unsafe([^A-Za-z0-9_]|$)' -e 'allow\([^)]*unsafe_code' "$d" | grep -v "^$d/os.rs:"
  grep -rnE --include='*.rs' -e 'process::(exit|abort)' -e 'libc::_exit' "$d"
  grep -q '^#!\[deny(unsafe_code)\]' "$d/main.rs" 2>/dev/null || echo "$d/main.rs: no #![deny(unsafe_code)]"
}
plant2() { # plant2 <file> <line>: a fixture src/ with main.rs (the deny) and os.rs (unsafe allowed), plus one line
  rm -rf "$F/src"; mkdir -p "$F/src"
  printf '#![deny(unsafe_code)]\nfn main() {}\n' > "$F/src/main.rs"
  printf '#![allow(unsafe_code)]\npub fn umask() { unsafe { libc::umask(0o077) }; }\n' > "$F/src/os.rs"
  [ -z "$1" ] || printf '%s\n' "$2" >> "$F/src/$1"
}
plant2 "" ""
check "unsafe_in_os: the scanner passes unsafe code in os.rs" [ -z "$(unsafe_hits "$F/src")" ]
for bad in 'cmd.rs|let n = unsafe { libc::getpid() };' 'cmd.rs|unsafe fn f() {}' 'cmd.rs|#![allow(unsafe_code)]' \
  'guard.rs|#[allow(dead_code, unsafe_code)]' 'cmd.rs|std::process::exit(1);' 'os.rs|    std::process::exit(0)' 'cmd.rs|use std::process::exit;' \
  'cmd.rs|std::process::abort();' 'os.rs|    unsafe { libc::_exit(0) };' 'cmd.rs|use libc::_exit;'; do
  plant2 "${bad%%|*}" "${bad#*|}"
  check "unsafe_in_os: the scanner catches a planted ${bad#*|} in ${bad%%|*}" [ -n "$(unsafe_hits "$F/src")" ]
done
plant2 "" ""; printf 'fn main() {}\n' > "$F/src/main.rs"
check "unsafe_in_os: the scanner catches a main.rs without #![deny(unsafe_code)]" [ -n "$(unsafe_hits "$F/src")" ]
hits="$(unsafe_hits "$SRC")"
check "unsafe_in_os: unsafe code only in src/os.rs, and no process::exit, process::abort or libc::_exit in src/" eval '[ -f "$SRC/os.rs" ] && [ -z "$hits" ]'
[ -z "$hits" ] || printf '%s\n' "$hits" | sed 's/^/    # /'

# ---- two_crates: zeroize and libc, nothing else; Cargo.lock is committed
# deps <Cargo.toml>: the names in every dependency table ([dependencies], dev-, build-, target.*.dependencies, and
# [dependencies.NAME] tables), sorted, on one line
deps() {
  awk '
    /^[[:space:]]*\[/ { h = $0; gsub(/[[:space:]]/, "", h); dep = 0
      if (h ~ /dependencies\]$/) { dep = 1 }
      else if (h ~ /dependencies\.[^]]+\]$/) { n = h; sub(/.*dependencies\./, "", n); sub(/\].*/, "", n); gsub(/"/, "", n); print n }
      next }
    dep && /^[[:space:]]*["A-Za-z0-9_-]+[[:space:]]*[=.]/ { n = $0; sub(/^[[:space:]]*/, "", n); sub(/[[:space:]]*[=.].*/, "", n); gsub(/"/, "", n); print n }
  ' "$1" | sort -u | tr '\n' ' '
}
printf '[package]\nname = "x"\n\n[dependencies]\nzeroize = "1"\nlibc = "0.2"\n' > "$F/Cargo.toml"
check "two_crates: the reader finds zeroize and libc" [ "$(deps "$F/Cargo.toml")" = "libc zeroize " ]
for extra in '[dependencies]\nserde = "1"' '[dev-dependencies]\ntempfile = "3"' '[build-dependencies]\ncc = "1"' \
  "[target.'cfg(unix)'.dependencies]\nrand = \"0.8\"" '[dependencies.nix]\nversion = "0.29"' '[dependencies]\nlibc.workspace = true\nhex = { version = "0.4" }'; do
  printf '[package]\nname = "x"\n\n[dependencies]\nzeroize = "1"\nlibc = "0.2"\n\n'"$extra"'\n' > "$F/Cargo.toml"
  check "two_crates: the reader catches a third crate ($(printf "$extra" | tr '\n' ' '))" [ "$(deps "$F/Cargo.toml")" != "libc zeroize " ]
done
check "two_crates: Cargo.toml depends on zeroize and libc only" [ "$(deps "$ROOT/Cargo.toml" 2>/dev/null)" = "libc zeroize " ]
check "two_crates: Cargo.lock holds ade-secrets, libc and zeroize only" \
  [ "$(sed -n 's/^name = "\(.*\)"$/\1/p' "$ROOT/Cargo.lock" 2>/dev/null | sort | tr '\n' ' ')" = "ade-secrets libc zeroize " ]
check "two_crates: Cargo.lock is committed" eval 'git -C "$ROOT" ls-files --error-unmatch Cargo.lock >/dev/null 2>&1'
rm -rf "$F"; trap - EXIT

# ---- bytes_and_newlines: values that are not UTF-8, or end in newlines, come back as the script gives them
t_setup; STORE_KIND=pass CLIP_KIND=xclip
check "the release binary is built" [ -x "$BINARY" ]
BIN="$SCRIPT"
for n in raw nl mid nul; do t_set "$n" "fixture-value-bytes-$n" --helper; done
P="$T/state/pass/ade-secrets"
printf 'fixture-\377\376\200-value\n' > "$P/raw"         # not UTF-8
printf 'fixture-nl-value\n\n\n' > "$P/nl"                 # trailing newlines: $(...) drops them all
printf 'first\nsecond\377\n\n' > "$P/mid"                 # a stored value of two lines (pass show prints it whole)
printf 'fixture-\000nul-value\n' > "$P/nul"              # a NUL byte: $(...) drops it
printf 'fixture-\377\376\200-value\n' > "$T/expect.raw"
printf 'fixture-nl-value\n' > "$T/expect.nl"
printf 'first\nsecond\377\n' > "$T/expect.mid"
printf 'fixture-nul-value\n' > "$T/expect.nul"
gives() { if [ "$1" = nul ]; then echo 'gives its bytes without the NUL, as $(...) drops it'; else echo "gives its bytes, trailing newlines trimmed to one"; fi; }
for B in "$SCRIPT" "$BINARY"; do
  for n in raw nl mid nul; do
    t_notty -- @claude /bin/sh -c "\"$B\" get $n"
    cp "$T/run/o.$T_N" "$T/got.$(label "$B").$n"
    check "bytes_and_newlines: $(label "$B"): get $n $(gives $n)" \
      eval '[ "$RC" = 0 ] && cmp -s "$T/got.$(label "$B").$n" "$T/expect.$n"'
  done
done
for n in raw nl mid nul; do
  check "bytes_and_newlines: get $n: the binary's bytes are the script's" cmp -s "$T/got.script.$n" "$T/got.binary.$n"
done
for B in "$SCRIPT" "$BINARY"; do
  clip_put ''
  # the clipboard is read as soon as copy reports, before its clearer can run (--for 3)
  BIN="$B"; t_tty "expect copied raw" "run cp '$T/state/clipboard' '$T/clip.$(label "$B")'" -- @ copy raw --for 3
  check "bytes_and_newlines: $(label "$B"): copy puts the bytes on the clipboard, no newline" \
    eval '[ "$RC" = 0 ] && printf "fixture-\377\376\200-value" | cmp -s - "$T/clip.$(label "$B")"'
  i=0; while [ -s "$T/state/clipboard" ] && [ $i -lt 200 ]; do sleep 0.1; i=$((i + 1)); done
  check "bytes_and_newlines: $(label "$B"): the clearer's digest matches those bytes, so it clears them" [ ! -s "$T/state/clipboard" ]
done
check "bytes_and_newlines: copy: the binary's clipboard bytes are the script's" cmp -s "$T/clip.script" "$T/clip.binary"
for B in "$SCRIPT" "$BINARY"; do
  l="$(label "$B")"; BIN="$B"
  printf 'fixture-clip-\377\376-value\n\n' > "$T/state/clipboard"
  t_tty -- @ set "clip$l" --clipboard
  cp "$P/clip$l" "$T/stored.$l" 2>/dev/null
  check "bytes_and_newlines: $l: set --clipboard stores the bytes, trailing newlines trimmed" \
    eval '[ "$RC" = 0 ] && printf "fixture-clip-\377\376-value\n" | cmp -s - "$T/stored.$l" && [ ! -s "$T/state/clipboard" ]'
done
check "bytes_and_newlines: set --clipboard: the binary stores the script's bytes" cmp -s "$T/stored.script" "$T/stored.binary"
# the binary reads at most 1 MiB of a tool's output: a clipboard over that is refused whole, never cut and stored (the
# script would store it all)
BIN="$BINARY"
head -c 1048576 /dev/zero | tr '\000' x > "$T/mib"
cp "$T/mib" "$T/state/clipboard"
t_tty -- @ set mib --clipboard
check "set --clipboard: binary: a clipboard of exactly 1 MiB is stored whole" \
  eval '[ "$RC" = 0 ] && [ "$(wc -c < "$P/mib")" -eq 1048577 ] && head -c 1048576 "$P/mib" | cmp -s - "$T/mib"'
{ cat "$T/mib"; printf x; } > "$T/state/clipboard"
t_tty -- @ set big --clipboard
check "set --clipboard: binary: a clipboard over 1 MiB is refused (exit 1); nothing stored or recorded; it is cleared" \
  eval '[ "$RC" = 1 ] && has "$OUT" "the clipboard holds more than 1 MiB; nothing stored" && [ ! -e "$P/big" ] && ! cut -f1 "$STORE/meta" 2>/dev/null | grep -qx big && [ ! -s "$T/state/clipboard" ]'
BIN="$SCRIPT"

# ---- the default SIGPIPE: get into a pipe nobody reads ends by the signal (exit 141), as the script does
t_env > "$T/input/env"
cat > "$T/input/pipe.py" <<'EOF'
# runs the key helper's get with its stdout on a pipe whose read end is closed: the first write gets SIGPIPE
import os, subprocess, sys
envf, claude, b, errf = sys.argv[1:5]
env = open(envf).read().split("\n")[:-1]
r, w = os.pipe()
os.close(r)
with open(errf, "wb") as e:
    rc = subprocess.call(["env", "-i"] + env + [claude, "/bin/sh", "-c", '"%s" get raw' % b],
                         stdin=subprocess.DEVNULL, stdout=w, stderr=e)
print(rc)
EOF
for B in "$SCRIPT" "$BINARY"; do
  rc="$(python3 "$T/input/pipe.py" "$T/input/env" "$T/bin/claude" "$B" "$T/run/pipe.err.$(label "$B")")"
  check "sigpipe: $(label "$B"): get into a pipe nobody reads ends by SIGPIPE (exit 141)" [ "$rc" = 141 ]
done

# ---- prompt_restored: Ctrl-C at the hidden prompt exits 130 and gives the terminal its echo back
t_setup; STORE_KIND=pass CLIP_KIND=xclip
cat > "$T/input/wrap.py" <<'EOF'
# runs the command in the same terminal and process group, survives its Ctrl-C, then reports the terminal's echo
import signal, subprocess, sys, termios
signal.signal(signal.SIGINT, lambda s, f: None)
rc = subprocess.call(sys.argv[1:])
echo = termios.tcgetattr(0)[3] & termios.ECHO
sys.stdout.write("\nrc=%d echo=%s\n" % (rc, "on" if echo else "off")); sys.stdout.flush()
sys.exit(rc if rc >= 0 else 1)
EOF
for B in "$SCRIPT" "$BINARY"; do
  l="$(label "$B")"
  OWN_PGRP=1 t_tty "expect value for" "sleep 0.3" 'send \x03' -- python3 "$T/input/wrap.py" "$B" set "alpha$l"
  check "prompt_restored: $l: Ctrl-C at the hidden prompt exits 130" eval '[ "$RC" = 130 ] && has "$OUT" "rc=130 "'
  check "prompt_restored: $l: echo is on again after it" has "$OUT" "echo=on"
  check "prompt_restored: $l: nothing is stored" [ ! -e "$T/state/pass/ade-secrets/alpha$l" ]
  check "prompt_restored: $l: nothing is recorded in meta" eval '! grep -q "alpha$l" "$STORE/meta" 2>/dev/null'
done

# ---- age_rename: when the encrypted file cannot be moved over the entry, set fails and leaves no temp file (binary only:
# the script's mv moves it into a folder of the entry's name)
t_setup; STORE_KIND=age CLIP_KIND=xclip
BIN="$BINARY"
t_unlock
mkdir -p "$STORE/age/entries/stuck.age/kept"
t_set stuck 'fixture-value-rename-1'
check "age_rename: binary: set fails (exit 1) when the rename fails; nothing recorded; no temp file left" \
  eval '[ "$RC" = 1 ] && has "$OUT" "could not store stuck" && ! cut -f1 "$STORE/meta" 2>/dev/null | grep -qx stuck && [ -z "$(ls "$STORE/age/entries" | grep "\.tmp\.")" ] && [ -d "$STORE/age/entries/stuck.age/kept" ]'
BIN="$SCRIPT"

# ---- get_fast: the key helper's get, 20 runs each, the two builds alternating so both see the same load
t_setup; STORE_KIND=keychain CLIP_KIND=xclip
t_set apikey 'fixture-value-fast-1' --helper
t_env > "$T/input/env"
python3 - "$TESTS_DIR/pty_run.py" "$T/input/env" "$T/bin/claude" "$SCRIPT" "$BINARY" "$T/run" > "$T/run/fast" <<'EOF'
import statistics, subprocess, sys, time
pty_run, envf, claude, script, binary, run = sys.argv[1:7]
env = open(envf).read().split("\n")[:-1]
times, bad = {script: [], binary: []}, []
for i in range(20):
    for b in ((script, binary) if i % 2 == 0 else (binary, script)):
        out, err = "%s/fast.out" % run, "%s/fast.err" % run
        cmd = ["python3", pty_run, "--no-pty", "--out", out, "--err", err, "--timeout", "60", "--",
               "env", "-i"] + env + [claude, "/bin/sh", "-c", '"%s" get apikey' % b]
        t0 = time.perf_counter(); rc = subprocess.call(cmd); dt = time.perf_counter() - t0
        got = open(out, "rb").read()
        if rc != 0 or got != b"fixture-value-fast-1\n":
            bad.append("%s run %d: rc=%d out=%r err=%r" % (b, i, rc, got, open(err, "rb").read()))
        times[b].append(dt)
ms = lambda b: statistics.median(times[b]) * 1000
print("script %.0f binary %.0f" % (ms(script), ms(binary)))
for line in bad:
    print("bad " + line)
EOF
FAST="$(head -1 "$T/run/fast")"
echo "# get_fast: median of 20 runs each (ms, through tests/pty_run.py and the security fake): ${FAST:-none}"
check "get_fast: all 40 runs serve the helper value" eval '[ -n "$FAST" ] && ! grep -q "^bad " "$T/run/fast"'
grep '^bad ' "$T/run/fast" | head -5 | sed 's/^/    # /'
check "get_fast: the binary's median is below the script's" eval 'set -- $FAST; [ "$2" -gt 0 ] && [ "$4" -lt "$2" ]'
t_done
