#!/bin/bash
# The agent guard's rules one at a time (docs/contract.md; bin/ade-secrets:86-120): each is shown to decide on its own,
# with a control beside it, so a rule that is dropped or loosened fails here. tests/run.sh runs this file on the script
# and on the binary.
#   is_claude: an argument path holding /claude/versions/, or @anthropic-ai/claude-code/, marks claude by itself (the
#     command name and the first two words are not claude);
#   helper_parent: claude through 3 shells is served, through 4 is refused;
#   session variables: one set to nothing still refuses;
#   the helper list: only a meta field of exactly "yes" serves.
. "$(dirname "$0")/lib.sh"
V1='fixture-value-rules-1'
t_setup; STORE_KIND=keychain CLIP_KIND=xclip
t_set apikey "$V1" --helper
check "setup: stored" [ "$RC" = 0 ]

# ---- is_claude: the two path rules, each alone
# fake_at <path>: the fake claude as a file not named claude (its command name and its first two words are not claude)
fake_at() { mkdir -p "$(dirname "$1")" && cp "$TESTS_DIR/fakes/claude" "$1" && chmod 755 "$1"; }
for p in "lib/claude/versions/2.0.0|lib/claude/other/2.0.0" \
  "node_modules/@anthropic-ai/claude-code/cli.js|node_modules/@anthropic-ai/other-code/cli.js"; do
  yes="$T/x/${p%%|*}" no="$T/x/${p#*|}"
  fake_at "$yes"; fake_at "$no"
  t_notty -- "$yes" /bin/sh -c "\"$BIN\" get apikey"
  check "is_claude: a process run from ${p%%|*} is claude: get serves it" [ "$RC" = 0 -a "$OUT" = "$V1" ]
  t_notty -- "$no" /bin/sh -c "\"$BIN\" get apikey"
  check "is_claude: ... and from ${p#*|} it is not: refused (exit 3)" [ "$RC" = 3 -a -z "$OUT" ]
done

# ---- helper_parent: only shells between claude and get, at most 4 steps up
cat > "$T/input/nest.sh" <<'EOF'
# nest.sh <n> <command...>: the command under n shells, none exec'd away (each waits for it, then exits with its status)
n="$1"; shift
if [ "$n" -le 1 ]; then "$@"; exit $?; fi
/bin/sh "$0" $((n - 1)) "$@"; exit $?
EOF
t_notty -- @claude /bin/sh "$T/input/nest.sh" 3 @ get apikey
check "helper_parent: claude, then 3 shells, then get: served" [ "$RC" = 0 -a "$OUT" = "$V1" ]
t_notty -- @claude /bin/sh "$T/input/nest.sh" 4 @ get apikey
check "helper_parent: claude, then 4 shells, then get: refused (exit 3)" [ "$RC" = 3 -a -z "$OUT" ]

# ---- session variables: set, even to nothing, is set
EXTRA_ENV=(CLAUDECODE=)
t_notty -- @claude /bin/sh -c "\"$BIN\" get apikey"
check "session variables: get with CLAUDECODE set to nothing is refused (exit 3)" eval '[ "$RC" = 3 ] && [ -z "$OUT" ] && has "$ERR" "CLAUDECODE is set"'
t_tty -- @ list --names
check "session variables: list with CLAUDECODE set to nothing is refused (exit 3)" eval '[ "$RC" = 3 ] && has "$OUT" "CLAUDECODE is set"'
EXTRA_ENV=()

# ---- the helper list: the field must be exactly yes
awk 'BEGIN { FS = OFS = "\t" } $1 == "apikey" { $7 = "yesno" } { print }' "$STORE/meta" > "$T/meta.new" && cat "$T/meta.new" > "$STORE/meta"
f7="$(awk -F'\t' '$1 == "apikey" { print $7 }' "$STORE/meta")"
t_notty -- @claude /bin/sh -c "\"$BIN\" get apikey"
check "the helper list: a field of yesno is not yes: refused (exit 3)" eval '[ "$f7" = yesno ] && [ "$RC" = 3 ] && [ -z "$OUT" ]'
check "no refusal printed the value" eval '! grep -q -F -- "$V1" "$T"/run/e.* "$T"/run/out.* 2>/dev/null'
t_done
