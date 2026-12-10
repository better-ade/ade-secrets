#!/bin/bash
# S10: the 1password store. `op` is the stand-in tests/fakes/op (never the real one; no test reaches the network): it
# logs every call's argv and environment, keeps its items under $T/state/op, and can be locked, slowed or made to
# print a sentinel in every field nobody asked for. The store is new in the binary: on the script (v1) it is an
# unknown store, refused; every other check runs on the binary.
. "$(dirname "$0")/lib.sh"
V1='fixture-value-op-1'
V2='fixture-value-op-2'
V3='fixture-op-"quoted"-\back-3'
SENT='fixture-sentinel-op-9'

if for_script; then
  t_setup; STORE_KIND=1password CLIP_KIND=xclip EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private)
  t_tty -- @ list
  check "kind_parses: the script (v1) has no 1password store: refused as an unknown store (exit 2)" [ "$RC" = 2 ]
  t_done; exit $?
fi

# op_setup [vault]: a fresh home on the 1password store, ADE_SECRETS_OP_VAULT set to the vault (default Private)
op_setup() { t_cleanup; t_setup; CLIP_KIND=xclip STORE_KIND=1password; EXTRA_ENV=("ADE_SECRETS_OP_VAULT=${1:-Private}"); OPS="$T/state/op"; mkdir -p "$OPS"; }
item() { echo "$OPS/items/$1/$2.json"; }   # item <vault> <title>: the stand-in's file for that item
value_of() { python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["value"], end="")' "$1" 2>/dev/null; }
op_calls() { grep '^CALL op ' "$T/state/calls.log"; }
called() { op_calls | grep -q -F -- "$1"; }   # called <text>: an op call's logged argv (a python list) holds it
READ_ALPHA="argv=['read', 'op://Private/ade-secrets.alpha/password']"
CREATE="argv=['item', 'create', '--vault', 'Private', '-']"
EDIT="argv=['item', 'edit', '"
VAULT_LIST="argv=['vault', 'list'"
ITEM_LIST="argv=['item', 'list'"
reset_log() { : > "$T/state/calls.log"; }
helper_get() { t_notty -- @claude /bin/sh -c "\"$BIN\" get $1"; }
ms() { python3 -c 'import time; print(int(time.time() * 1000))'; }
# all_killed: every op the stand-in started has ended (an op past its deadline was killed, not left running)
# all_killed: every op the command started is gone (looked up with ps, no signal sent); at least one was started
all_killed() {
  local p; [ -s "$OPS/pids" ] || return 1
  while read -r p; do ps -o args= -p "$p" 2>/dev/null | grep -qF -- "$T/bin/op" && return 1; done < "$OPS/pids"
  return 0
}
# opv: the recorded vault, nothing when none is recorded
opv() { cat "$STORE/op-vault" 2>/dev/null; }
# only_in <value> <file>: of every file in the test's folder, only <file> holds the value ($T/input: what was typed)
only_in() { [ "$(grep -r -l -F -- "$1" "$T" 2>/dev/null | grep -v "^$T/input/")" = "$2" ]; }

# ---- AC1 kind_parses
op_setup
t_set alpha "$V1" --helper
check "kind_parses: ADE_SECRETS_STORE=1password stores in the 1password store" \
  eval '[ "$RC" = 0 ] && has "$OUT" "stored alpha in the 1password store" && [ "$(cat "$STORE/store")" = 1password ]'
t_tty -- @ status
check "kind_parses: status names the store and its vault" \
  eval '[ "$RC" = 0 ] && has "$OUT" "store: 1password (recorded)" && has "$OUT" "entries: 1" && has "$OUT" "1password vault: Private"'
t_tty -- @ store 1password
check "kind_parses: store 1password is a store" eval '[ "$RC" = 0 ] && has "$OUT" "the store is already 1password"'
t_tty -- @ store bogus
check "kind_parses: store's unknown-store message lists 1password" eval '[ "$RC" = 2 ] && has "$OUT" "keychain|pass|age|1password"'
STORE_KIND=bogus; t_tty -- @ list; STORE_KIND=1password
check "kind_parses: ADE_SECRETS_STORE's unknown-store message lists 1password" eval '[ "$RC" = 2 ] && has "$OUT" "keychain|pass|age|1password"'
t_tty -- @ help
check "kind_parses: the usage lists 1password" eval 'has "$OUT" "store [keychain|pass|age|1password]" && has "$OUT" "ADE_SECRETS_STORE=keychain|pass|age|1password"'
t_tty -- @ lock
check "kind_parses: lock: the 1password store keeps no session of its own" eval '[ "$RC" = 0 ] && has "$OUT" "the 1password store has no session to lock"'

# ---- AC2 read_by_reference
reset_log
helper_get alpha
check "read_by_reference: the key helper's get prints the value" [ "$RC" = 0 -a "$OUT" = "$V1" -a -z "$ERR" ]
check "read_by_reference: ... read with op read op://Private/ade-secrets.alpha/password" called "$READ_ALPHA"
check "read_by_reference: ... after one op vault list check" eval '[ "$(op_calls | grep -c -F -- "$VAULT_LIST")" = 1 ]'
reset_log; clip_put ''
t_tty -- @ copy alpha --for 30
check "read_by_reference: copy puts the value on the clipboard" eval '[ "$RC" = 0 ] && [ "$(clip)" = "$V1" ] && hasnt "$OUT" "$V1"'
check "read_by_reference: ... read by reference too" called "$READ_ALPHA"
check "read_by_reference: no op call carried the value in argv or environment" eval '! grep -q -F -- "$V1" "$T/state/calls.log"'

# ---- AC3 set_value_off_argv
op_setup
reset_log
t_set alpha "$V1" --helper
check "set_value_off_argv: set stores the value in a Password item ade-secrets.alpha, field password" \
  eval '[ "$RC" = 0 ] && [ "$(value_of "$(item Private ade-secrets.alpha)")" = "$V1" ]'
check "set_value_off_argv: ... through op item create - (a template on stdin)" called "$CREATE"
check "set_value_off_argv: the value is in no op argv and no op environment" eval 'op_calls >/dev/null && ! grep -q -F -- "$V1" "$T/state/calls.log"'
check "set_value_off_argv: ... in no file but the stand-in's item (none in the store's folder, no temp file)" only_in "$V1" "$(item Private ade-secrets.alpha)"
check "set_value_off_argv: ... and not on the screen" hasnt "$OUT" "$V1"
reset_log
t_set alpha "$V2"
check "set_value_off_argv: set again edits the same item (op item edit, no second item)" \
  eval '[ "$RC" = 0 ] && [ "$(value_of "$(item Private ade-secrets.alpha)")" = "$V2" ] && [ "$(ls "$OPS/items/Private" | wc -l | tr -d " ")" = 1 ] && called "$EDIT" && ! called "$CREATE"'
check "set_value_off_argv: ... with neither value in argv, environment or another file" \
  eval '! grep -q -F -e "$V1" -e "$V2" "$T/state/calls.log" && only_in "$V2" "$(item Private ade-secrets.alpha)" && [ -z "$(grep -r -l -F -- "$V1" "$T" | grep -v "^$T/input/")" ]'
helper_get alpha
check "set_value_off_argv: read back through the stand-in" [ "$RC" = 0 -a "$OUT" = "$V2" ]
t_set quoted "$V3" --helper
helper_get quoted
check "set_value_off_argv: quotes and backslashes survive the template" [ "$RC" = 0 -a "$OUT" = "$V3" ]

# ---- AC4 has_list_no_value
printf '%s\n' "$SENT" > "$OPS/sentinel"
reset_log
t_tty -- @ list
check "has_list_no_value: list shows the entries" eval '[ "$RC" = 0 ] && has "$OUT" alpha && has "$OUT" quoted'
check "has_list_no_value: ... and neither a value nor the sentinel" eval 'hasnt "$OUT" "$V2" && hasnt "$OUT" fixture-op- && hasnt "$OUT" "$SENT"'
t_tty -- @ list --names
check "has_list_no_value: list --names (the hub's --has) names them, nothing else" eval '[ "$RC" = 0 ] && [ "$OUT" = "$(printf "alpha\nquoted")" ]'
check "has_list_no_value: neither reads a value: no op call but op item list" eval '[ -z "$(op_calls | grep -v -F -- "$ITEM_LIST")" ]'
# the title scan: an item whose other fields name ade-secrets.beta, or whose title only starts with it, is not beta's
python3 - "$OPS/items/Private" <<'EOF'
import json, os, sys
d = sys.argv[1]
for t, extra in (("ade-secrets.beta-old", {}), ("Shared login", {"info": "ade-secrets.beta"})):
    it = {"id": "idecoy" + str(len(t)), "title": t, "category": "PASSWORD", "value": "decoy-value"}
    it.update(extra)
    json.dump(it, open(os.path.join(d, t + ".json"), "w"))
EOF
reset_log
t_set beta 'fixture-value-op-beta'
check "has_list_no_value: the title scan matches the title only: beta is created, the look-alikes untouched" \
  eval '[ "$RC" = 0 ] && [ "$(value_of "$(item Private ade-secrets.beta)")" = fixture-value-op-beta ] && [ "$(value_of "$(item Private ade-secrets.beta-old)")" = decoy-value ] && [ "$(value_of "$(item Private "Shared login")")" = decoy-value ]'
check "has_list_no_value: no message of set holds the sentinel" hasnt "$OUT" "$SENT"
rm -f "$OPS/sentinel"

# ---- AC5 forget_keeps_item
mkdir -p "$STORE/notes/1password" && printf 'a note\n' > "$STORE/notes/1password/alpha"
reset_log
t_tty "expect type the name" "send alpha\n" -- @ forget alpha
check "forget_keeps_item: forget after typing the name says the item stays" \
  eval '[ "$RC" = 0 ] && has "$OUT" "forgot alpha here; its item stays in 1Password (delete it there)"'
check "forget_keeps_item: the record and the notes are gone" eval '! cut -f1 "$STORE/meta" | grep -qx alpha && [ ! -e "$STORE/notes/1password/alpha" ]'
check "forget_keeps_item: the stand-in's item is still there, value and all" [ "$(value_of "$(item Private ade-secrets.alpha)")" = "$V2" ]
check "forget_keeps_item: forget made no op call (nothing deleted or archived in 1Password)" eval '[ -z "$(op_calls)" ]'
t_tty "expect type the name" "send wrong\n" -- @ forget quoted
check "forget_keeps_item: a wrong name forgets nothing" eval '[ "$RC" = 1 ] && cut -f1 "$STORE/meta" | grep -qx quoted'

# ---- AC6 failures (the sentinel in op's stderr and every field; it is never in a message)
op_setup
t_set alpha "$V1" --helper
printf '%s\n' "$SENT" > "$OPS/sentinel"
t_remove_fake op
t_tty -- @ copy alpha
check "failures: op not on PATH: exit 1, the store is not switched" \
  eval '[ "$RC" = 1 ] && has "$OUT" "ade-secrets: the 1password store needs the op command; it is not switched to another store" && [ "$(cat "$STORE/store")" = 1password ]'
cp "$TESTS_DIR/fakes/op" "$T/bin/op"
touch "$OPS/locked"
t_tty -- @ copy alpha
check "failures: op vault list fails (locked, not signed in): exit 5" \
  eval '[ "$RC" = 5 ] && has "$OUT" "ade-secrets: 1Password is locked or not signed in: unlock the app, approve the prompt, run again"'
helper_get alpha
check "failures: ... the key helper's get too, nothing on stdout" eval '[ "$RC" = 5 ] && [ -z "$OUT" ] && has "$ERR" "1Password is locked or not signed in"'
t_set gamma 'fixture-value-op-gamma'
check "failures: ... set too, and nothing is recorded" eval '[ "$RC" = 5 ] && ! cut -f1 "$STORE/meta" | grep -qx gamma'
rm -f "$OPS/locked"
rm -f "$(item Private ade-secrets.alpha)"
t_tty -- @ copy alpha
check "failures: item not found: exit 1, names the item and the vault" eval '[ "$RC" = 1 ] && has "$OUT" "ade-secrets: no item ade-secrets.alpha in vault Private"'
helper_get alpha
check "failures: ... the key helper's get too" eval '[ "$RC" = 1 ] && [ -z "$OUT" ] && has "$ERR" "no item ade-secrets.alpha in vault Private"'
check "failures: op's own stderr is never shown" eval 'hasnt "$OUT$ERR" "[ERROR]" && hasnt "$OUT$ERR" "a note on stderr"'
check "failures: the sentinel is in no message of these commands" eval '[ -z "$(grep -r -l -F -- "$SENT" "$T/run")" ]'
op_setup Nope
printf '%s\n' "$SENT" > "$OPS/sentinel"
t_set alpha "$V1"
check "failures: vault not in the list: exit 1, names it; nothing recorded" \
  eval '[ "$RC" = 1 ] && has "$OUT" "ade-secrets: no vault named Nope (ADE_SECRETS_OP_VAULT)" && [ ! -e "$STORE/store" ] && [ ! -e "$STORE/op-vault" ] && ! cut -f1 "$STORE/meta" 2>/dev/null | grep -qx alpha'
op_setup; EXTRA_ENV=()
t_set alpha "$V1"
check "failures: no vault configured: exit 2" eval '[ "$RC" = 2 ] && has "$OUT" "ade-secrets: name a vault: ADE_SECRETS_OP_VAULT=<name>" && [ ! -e "$STORE/store" ]'
STORE_KIND=; t_tty -- @ store 1password; STORE_KIND=1password
check "failures: ... store 1password too; nothing recorded" eval '[ "$RC" = 2 ] && has "$OUT" "name a vault: ADE_SECRETS_OP_VAULT=<name>" && [ ! -e "$STORE/store" ]'
for bad in 'a/b' '-x' ' lead' 'op://x'; do
  EXTRA_ENV=("ADE_SECRETS_OP_VAULT=$bad")
  t_tty -- @ list
  check "failures: a vault name a reference cannot carry ($bad) exits 2" eval '[ "$RC" = 2 ] && has "$OUT" "a vault name is"'
done
check "failures: ... nor of these" eval '[ -z "$(grep -r -l -F -- "$SENT" "$T/run")" ]'

# ---- AC7 deadline
op_setup
t_set alpha "$V1" --helper
EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private ADE_SECRETS_OP_TIMEOUT=1)
for call in vault read; do
  echo 30 > "$OPS/sleep.$call"; : > "$OPS/pids"
  s=$(ms); t_tty -- @ copy alpha; e=$(ms)
  check "deadline: op asleep in $call past ADE_SECRETS_OP_TIMEOUT=1: exit 5 within 3 s ($((e - s)) ms)" \
    eval '[ "$RC" = 5 ] && [ $((e - s)) -lt 3000 ] && has "$OUT" "ade-secrets: 1Password did not answer in 1 s (approve the prompt in the app)"'
  check "deadline: ... the sleeping op was killed" all_killed
  rm -f "$OPS/sleep.$call"
done
echo 30 > "$OPS/sleep.edit"
s=$(ms); t_set alpha "$V2"; e=$(ms)
check "deadline: set: op asleep in item edit is killed: exit 5 in time; the record is unchanged" \
  eval '[ "$RC" = 5 ] && [ $((e - s)) -lt 4000 ] && all_killed && [ "$(value_of "$(item Private ade-secrets.alpha)")" = "$V1" ]'
rm -f "$OPS/sleep.edit"
for bad in 0 301 abc -1 1.5 ' 5'; do
  EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private "ADE_SECRETS_OP_TIMEOUT=$bad")
  t_tty -- @ copy alpha
  check "deadline: ADE_SECRETS_OP_TIMEOUT=$bad exits 2" eval '[ "$RC" = 2 ] && has "$OUT" "ADE_SECRETS_OP_TIMEOUT takes seconds, 1 to 300"'
done
EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private ADE_SECRETS_OP_TIMEOUT=300)
clip_put ''; t_tty -- @ copy alpha
check "deadline: 300 is allowed" eval '[ "$RC" = 0 ] && [ "$(clip)" = "$V1" ]'

# ---- AC8 vault_recorded_once
op_setup
printf 'Private\nDev Keys\n' > "$OPS/vaults"
t_set alpha "$V1"
check "vault_recorded_once: the first set records the vault with the store" eval '[ "$RC" = 0 ] && [ "$(opv)" = Private ]'
EXTRA_ENV=("ADE_SECRETS_OP_VAULT=Dev Keys")
t_tty -- @ list
check "vault_recorded_once: a different ADE_SECRETS_OP_VAULT later exits 2" \
  eval '[ "$RC" = 2 ] && has "$OUT" "to change it: ade-secrets store 1password" && [ "$(opv)" = Private ]'
t_set beta "$V2"
check "vault_recorded_once: ... set too, and nothing is written in either vault" \
  eval '[ "$RC" = 2 ] && [ ! -e "$(item "Dev Keys" ade-secrets.beta)" ] && [ ! -e "$(item Private ade-secrets.beta)" ] && [ "$(opv)" = Private ]'
EXTRA_ENV=()
t_tty -- @ list --names
check "vault_recorded_once: unset later, the recorded vault is used" eval '[ "$RC" = 0 ] && [ "$OUT" = alpha ]'
EXTRA_ENV=("ADE_SECRETS_OP_VAULT=Dev Keys"); STORE_KIND=
t_tty -- @ store 1password
check "vault_recorded_once: store 1password re-records it" \
  eval '[ "$RC" = 0 ] && [ "$(opv)" = "Dev Keys" ] && has "$OUT" "1password vault: Private -> Dev Keys"'
EXTRA_ENV=(); STORE_KIND=1password
reset_log
t_set beta "$V2" --helper
helper_get beta
check "vault_recorded_once: then items go to and come from that vault" \
  eval '[ "$RC" = 0 ] && [ "$OUT" = "$V2" ] && [ "$(value_of "$(item "Dev Keys" ade-secrets.beta)")" = "$V2" ] && op_calls | grep -q -F "op://Dev Keys/ade-secrets.beta/password"'
STORE_KIND=; t_tty -- @ store 1password; STORE_KIND=1password
check "vault_recorded_once: store 1password with no ADE_SECRETS_OP_VAULT keeps it" eval '[ "$RC" = 0 ] && [ "$(opv)" = "Dev Keys" ]'
printf '../x\n' > "$STORE/op-vault"
t_tty -- @ list --names
check "vault_recorded_once: a damaged record stops the store (exit 1) and says how to fix it" \
  eval '[ "$RC" = 1 ] && has "$OUT" "fix it with: ADE_SECRETS_OP_VAULT=<name> ade-secrets store 1password"'
EXTRA_ENV=("ADE_SECRETS_OP_VAULT=Private"); STORE_KIND=; t_tty -- @ store 1password; EXTRA_ENV=(); STORE_KIND=1password
check "vault_recorded_once: ... and that fix works" eval '[ "$RC" = 0 ] && [ "$(opv)" = Private ] && has "$OUT" "1password vault: Private recorded"'

# ---- AC9 switching
op_setup; STORE_KIND=keychain
t_set kc1 'fixture-value-op-kc1'
STORE_KIND=
t_tty -- @ store 1password
check "switching: keychain -> 1password is announced, with the entry left in keychain" \
  eval '[ "$RC" = 0 ] && has "$OUT" "switched store: keychain -> 1password; nothing was moved" && has "$OUT" "1 entry left in keychain: kc1" && [ "$(cat "$STORE/store")" = 1password ] && [ "$(opv)" = Private ]'
t_set op1 'fixture-value-op-op1'
check "switching: the next set goes to 1password" eval '[ "$RC" = 0 ] && [ "$(value_of "$(item Private ade-secrets.op1)")" = fixture-value-op-op1 ]'
t_tty -- @ store keychain
check "switching: 1password -> keychain reports the entries left in 1password; nothing moved" \
  eval '[ "$RC" = 0 ] && has "$OUT" "switched store: 1password -> keychain" && has "$OUT" "1 entry left in 1password: op1 (ade-secrets store 1password reaches them)" && [ -e "$(item Private ade-secrets.op1)" ] && [ -e "$T/state/keychain/ade-secrets/kc1" ] && [ ! -e "$T/state/keychain/ade-secrets/op1" ]'
STORE_KIND=1password; t_tty -- @ list
check "switching: a different ADE_SECRETS_STORE is refused as today" \
  eval '[ "$RC" = 2 ] && has "$OUT" "ADE_SECRETS_STORE=1password but the recorded store is keychain" && [ "$(cat "$STORE/store")" = keychain ]'
op_setup; STORE_KIND=
t_tty -- @ store 1password
check "switching: store 1password on a fresh home records it" \
  eval '[ "$RC" = 0 ] && has "$OUT" "store: 1password recorded" && has "$OUT" "1password vault: Private recorded" && [ "$(cat "$STORE/store")" = 1password ]'

# ---- AC10 guard_unchanged
op_setup
t_set alpha "$V1" --helper
t_set beta "$V2"
reset_log
EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private CLAUDECODE=1)
for c in "list" "list --names" "set gamma" "copy alpha" "forget alpha" "store" "store 1password" "status" "lock" "unlock" "vault" "get alpha"; do
  t_notty -- @claude @ $c
  check "guard_unchanged: in an agent session, $c is refused (exit 3)" eval '[ "$RC" = 3 ] && [ -z "$OUT" ]'
done
check "guard_unchanged: ... and no op was called" eval '[ -z "$(op_calls)" ]'
EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private)
helper_get alpha
check "guard_unchanged: the key helper's get serves a helper entry" [ "$RC" = 0 -a "$OUT" = "$V1" ]
reset_log
helper_get beta
check "guard_unchanged: ... never an entry not set --helper, and op is not asked" eval '[ "$RC" = 3 ] && [ -z "$OUT" ] && [ -z "$(op_calls)" ]'
EXTRA_ENV=(ADE_SECRETS_OP_VAULT=Private ADE_SECRETS_OP_TIMEOUT=1)
echo 30 > "$OPS/sleep.read"; : > "$OPS/pids"
s=$(ms); helper_get alpha; e=$(ms)
check "guard_unchanged: the key helper's get honours the deadline: exit 5 within 3 s ($((e - s)) ms), op killed" \
  eval '[ "$RC" = 5 ] && [ -z "$OUT" ] && [ $((e - s)) -lt 3000 ] && all_killed && has "$ERR" "1Password did not answer in 1 s"'
t_done
