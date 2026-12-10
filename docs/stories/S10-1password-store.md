# S10: a 1Password store, next to keychain, pass and age

Status: **Approved by the owner, 2026-12-10** (picker: A, as written, with every default). Asked for on 2026-12-10: "please add 1pass"; asked what that should do,
the owner picked "1Password as a store" (not hub-only, a one-time import, or the `op` CLI on the ADE Computer).
Risk: **high** (secrets; a value crosses a new tool). Review: the build's thorough review plus one adversarial pass, on
the stronger model; at most one fix round. Verification: `bash tests/run.sh` (unchanged).
Companion: hub story OP1 (`docs/stories/OP1-1password-store-in-bin-secret.md` in the hub repo).

## Why
People who keep their keys in 1Password cannot use ade-secrets without copying them into the Keychain, pass or age. The
keys should stay in the person's vault and be read with `op read` only when needed, never copied to disk.

## The change
A fourth store, `1password` (`Kind::OnePassword` in `src/store.rs:18-43`; `ADE_SECRETS_STORE=1password`;
`ade-secrets store 1password`). It runs the `op` command the way the other stores run `security`, `pass` and `age`
(`src/run.rs`: arguments straight to `Command`, never a shell).

- **Where items live.** The vault is named in config, a name only: `ADE_SECRETS_OP_VAULT` on the first `set` or on
  `ade-secrets store 1password`; it is then recorded in `<home>/op-vault` and, like the store, never changed by a
  different value in the environment (exit 2, "to change it: ade-secrets store 1password"). One item per entry: category
  Password, title `ade-secrets.<name>` (a v2 name is `<scope>.<key>`, so the title reads `ade-secrets.<scope>.<key>`),
  value in the field `password`. A value is read with `op read "op://<vault>/ade-secrets.<name>/password"`.
- **`get`, `copy`, `run` (S4)** read through `get_value`; `copy` puts it on the clipboard as today.
- **`has` and `list`** never read a value: `op item list --vault <vault> --format json` carries titles and ids only.
  `list` shows the same table from `meta`.
- **`set` with no value in argv or in a child's environment.** The value goes on `op`'s stdin as a JSON item template
  (`op item create` and `op item edit` take a template on stdin), built in a wiped buffer. If the build's first check
  (C1) shows the installed `op` cannot take it on stdin, `set` refuses on this store (exit 3, "set it in the 1Password
  app; ade-secrets reads it from there") and AC 3 changes to test that refusal. Never `op item create ... password=<value>`:
  that puts the value in argv.
- **`forget` never deletes in 1Password.** It asks for the name as today, removes the entry's record from `meta` and its
  notes, and says `forgot <name> here; its item stays in 1Password (delete it there)`.
- **Switching** follows the existing rules: recorded by the first `set`, changed only by `ade-secrets store`; entries
  stay where they are and are reported as "left in 1password". `store 1password` needs `op` on PATH and a vault name.
- **Agent sessions.** The guard is unchanged: `get` only for Claude Code's key helper on an entry marked `--helper`; every
  other command stays refused in an agent session. The 1Password approval prompt appears on the person's screen; every
  `op` call has a deadline, `ADE_SECRETS_OP_TIMEOUT` seconds (default 30, 1 to 300), after which `op` is killed and the
  command exits 5, so a key helper or a service never hangs on an unanswered prompt.
- **Failures** (messages start `ade-secrets:`, name the vault or item, never carry a value; `op`'s own stderr is read
  for nothing and never shown). One check per command: `op vault list` (not `op whoami`, which says "not signed in" even
  when the desktop app works; there is one approval prompt per shell, so a command makes one session of calls):

| Case | Exit | Message |
|---|---|---|
| `op` not on PATH | 1 | the 1password store needs the op command; it is not switched to another store |
| `op vault list` fails (locked, not signed in) | 5 | 1Password is locked or not signed in: unlock the app, approve the prompt, run again |
| deadline passed | 5 | 1Password did not answer in N s (approve the prompt in the app) |
| vault not in the list | 1 | no vault named V (ADE_SECRETS_OP_VAULT) |
| item not found | 1 | no item ade-secrets.NAME in vault V |
| no vault configured | 2 | name a vault: ADE_SECRETS_OP_VAULT=<name> |

Headless Linux (the ADE Computer, Fly): `OP_SERVICE_ACCOUNT_TOKEN` is itself a secret. This story neither reads, stores
nor forwards it; `op` finds it in the environment of a person's login if it is there. Out of scope (open question 4).

## Acceptance criteria (each named by its test; tests use a stand-in `op` in `tests/fakes/op`, never the real one)
1. **kind_parses**: `1password` is a store: `ADE_SECRETS_STORE=1password`, `store 1password`, `status`, and the
   "unknown store" messages list it; the other stores' tests pass unchanged.
2. **read_by_reference**: `get` (helper entry), `copy` and `run` read with `op read op://V/ade-secrets.NAME/password`; the
   stand-in's log shows the vault, title and field in argv and no value.
3. **set_value_off_argv**: `set` stores through stdin; the value is in no argv, no environment of any `op` call, and no file
   under the test's state; stored and read back through the stand-in. (Variant if C1 fails: **set_refuses**.)
4. **has_list_no_value**: `has` and `list` call only `op item list`; the stand-in prints a sentinel value in stderr and in
   every unrelated field, and neither command's output holds it.
5. **forget_keeps_item**: `forget` removes the record and leaves the stand-in's item; the message says so.
6. **failures**: each row of the table above gives its exit and message; the sentinel never appears in any message.
7. **deadline**: a stand-in that sleeps past `ADE_SECRETS_OP_TIMEOUT` is killed; exit 5 within the limit plus 2 s; bad
   values of the variable exit 2.
8. **vault_recorded_once**: the vault is recorded with the store; a different `ADE_SECRETS_OP_VAULT` later exits 2 and
   changes nothing; `store 1password` re-records it.
9. **switching**: to and from 1password via `store` reports the entries "left in" the other store, moves nothing, and a
   different `ADE_SECRETS_STORE` is refused as today.
10. **guard_unchanged**: in an agent session every command but a helper `get` is still refused (3) on this store; the key
    helper's `get` works and honours the deadline.

## Contract
`docs/contract-v2.md` gains a section "The 1password store": item layout, `ADE_SECRETS_OP_VAULT`,
`ADE_SECRETS_OP_TIMEOUT`, exit 5 for locked or timed out (v1 says 5 is the age store only; it becomes "the store cannot
answer now"). **To confirm by the builder against the real `op`, written into the file with its version and date:**
C1 `op item create` and `op item edit` take a JSON template on stdin and never print the value; C2
`op item list --format json` holds no field values; C3 `op vault list` is the right signed-in check with the desktop
app; C4 `op read` exit code for a missing item vs a locked app. Where one does not hold, change the design.

## Manual check for the owner (real `op`, throwaway value, your own terminal)
1. `ADE_SECRETS_STORE=1password ADE_SECRETS_OP_VAULT=<a test vault> ade-secrets set owner.op --helper`; type `throwaway-1`.
2. In 1Password the item `ade-secrets.owner.op` is in that vault. `ps` during step 1 shows no value.
3. `ade-secrets copy owner.op`: the app asks once; paste shows `throwaway-1`; the clipboard clears.
4. Lock 1Password, run `ade-secrets copy owner.op`: exit 5 within 30 s, a clear message.
5. `ade-secrets forget owner.op`: the item is still in 1Password; delete it there.

## Out of scope
Importing existing 1Password items, other item categories or field names, `op run`, the hub (OP1), service-account
tokens, listing items not made by ade-secrets, deleting in 1Password, a Rust JSON crate (the title scan is a few lines).

## Open questions (the owner approved every default on 2026-12-10)
1. **set**: stdin JSON template (default) or refuse and set in the app.
2. **forget**: keep the item, drop the record (default) or archive the item in 1Password after the typed confirmation.
3. **Item title and field**: `ade-secrets.<name>` and `password` (default) or a title with the vault's own tag/folder.
4. **Linux headless**: out (default; use age or pass) or in, with the token read from a 0600 file.

## S10 verification (reviewer, 2026-12-10)

**Verdict: Done.** The verification command passes on 0390f8c, run by the reviewer, and no material flaw was found.
Risk high: the build's thorough review, one adversarial pass, and the gate. The real `op` was run only with `--version`
and `<cmd> --help`. Every other `op` call went to the stand-in, in scratch copies.

### Gate
`nice -n 19 bash tests/run.sh` on 0390f8c (clean tree), macOS, under a process-count watchdog that never fired. The
tail of the real output:

```
ok - build: cargo test --locked
ok - build: cargo clippy --locked --all-targets -- -D warnings
ok - build: cargo build --release --locked
# test_1password: 1 passed, 0 failed
...
# test_1password: 91 passed, 0 failed
...
# test_rust: 81 passed, 0 failed
# 37 test files, 1082 checks, 0 failed; bash 5.3.20(1)-release on Darwin
ok
exit 0
```

`cargo test`: `test result: ok. 39 passed; 0 failed` (6 in `op`).

### Tests against the ACs
Each of the 10 ACs has named checks in `tests/test_1password.sh`. Mutants were built from a scratch copy of 0390f8c and
run against `tests/test_1password.sh`, plus `cargo test` for the `op.rs` mutants:

| Mutant | Change | Caught by |
|---|---|---|
| M1 | `run.rs`: `op`'s stderr inherited | failures: op's own stderr is never shown (+3) |
| M2 | `run.rs`: the value put in `op`'s environment | set_value_off_argv: the value is in no op argv and no op environment (+2) |
| M3 | `run.rs`: no kill at the deadline | deadline: exit 5 within 3 s (took 30101 ms) (+3) |
| M4 | `cmd.rs`: forget does not keep the item | forget_keeps_item: forget made no op call (+2) |
| M5 | `store.rs`: any vault counts as listed | failures: vault not in the list: exit 1, names it |
| M6 | `op.rs`: the env vault overrides the recorded one | vault_recorded_once: a different ADE_SECRETS_OP_VAULT later exits 2 (+2) |
| M7 | `store.rs`: title matched by prefix | has_list_no_value: the title scan matches the title only |
| M8 | `op.rs`: `"` not escaped in the template | set_value_off_argv: quotes and backslashes survive the template (+3), and 2 unit tests |
| M9 | `op.rs`: a timeout of 0 accepted | deadline: ADE_SECRETS_OP_TIMEOUT=0 exits 2, and unit `timeouts` |
| M10 | `store.rs`: no vault check before `op read` | read_by_reference: after one op vault list check (+1) |
| M11 | `cmd.rs`: copy hides the store's own message | failures: op vault list fails: exit 5 (+3) |

All 11 mutants were caught. Every mutant fails at least one check, and the clean build passes all 91.

### Thorough review
- `op` runs with no shell. `op`'s stderr goes to `/dev/null`. Its stdout is held in a buffer that is wiped on drop and
  capped at 1 MiB. The value reaches `op` only through the stdin template.
- The deadline sends SIGKILL to `op` and reaps it on every path: writing, reading, full, interrupted, and waiting.
- Each command makes one `op vault list` check. An item is found only by its exact title. `forget` never calls `op`.
- Both guards run before the store or `op-vault` is read.
- Keychain, pass and age behave as before: their code changed only in messages and `KINDS`, no other test file
  changed, and the full suite is green.

Departures from the story, each judged in scope and sound:
- `has` and `run` do not exist in 0.3.1 (S3 and S4 are not built), so AC2 and AC4 cover get, copy, list and
  `list --names`.
- The vault-name limit keeps a crafted name out of the `op://` reference. Any other vault can still be named by its id.
- Values must be UTF-8 because the template is JSON.
- `store 1password` re-records a damaged `op-vault`, which is AC8's fix path.
- `status` shows the vault name only.
- The store exists only in the Rust binary. The script refuses it as an unknown store (exit 2), and the README says so.

### Adversarial pass (stand-in `op`, scratch homes)
- **(a) A value into argv, env, a file, a log or output.** Six values went through `--clipboard`: a break-out
  that adds an `ade-secrets.evil` item with its own fields, quotes and backslashes, control bytes (tab, 0x01, ESC,
  DEL), U+2028 and an emoji, `\u0000` as text, and a title change to `ade-secrets.alpha`. Each
  was stored and read back exactly. No `evil` item was made, the seed item was unchanged, and the value showed up in no
  argv, env, log, other file or output. A non-UTF-8 value exits 1 with no `op` call, and the clipboard is cleared. A
  NUL is dropped when the clipboard is read; that code predates S10 and is the same for every store. A 300 KB value
  round-trips. When `create` fails and `op` echoes its input, the output shows no value. Nothing got through.
- **(b) A read outside `ade-secrets.<name>` or the recorded vault.** These names all exit 2 with no `op` call: `a/b`,
  `a?b`, `a#b`, `a%2Fb`, `..`, `../alpha`, a space, a Cyrillic `а`, `-x`, `.x`, `alpha/password` and
  `alpha?attribute=otp`. `ALPHA` exits 1 with no `op` call (not in meta). These vault values all exit 2 with no `op`
  call: `/ ? # %`, `..`, a leading or trailing space, a tab, a Cyrillic `і`, `op://...` and `-Private`. A case
  change or another vault against the record exits 2. On a fresh home, `private` for `Private` exits 1 ("no vault
  named private"). Nothing got through.
- **(c) A hang past the deadline (1 s).** `op` ignoring TERM, INT and HUP: exit 5 in 1285 ms, `op` killed. `op`
  closing stdout and staying: exit 5 in 1099 ms. `op` never reading a 300 KB template: exit 5 in 1344 ms, clipboard
  cleared. `op` flooding stdout: exit 5 in 100 ms at the 1 MiB cap. `op` forking a child that holds its stdout, or
  starting a child and sleeping: exit 5 in 1136 ms and 1097 ms, but the child outlives the command (residual 1). Three
  slow calls of 0.9 s each: 2998 ms in all (residual 3). No command hung.
- **(d) Getting past the agent-session guard.** Each session variable set but empty refuses `get` and `copy` on a
  terminal (3). With a claude parent, no session variable and no tty, `copy`, `set`, `store 1password`, `status`,
  `list`, `forget` and `vault` are each refused (3). Also refused (3): `get` with a non-claude parent, `get` on a
  terminal, and a non-helper entry through `get` or `helper`. None of these made an `op` call. A key helper with
  another vault in its environment exits 2. Nothing got through.
- **(e) Tampering with `op-vault` or meta.** A bad `op-vault` exits 1 with no read. The bad values tried were
  `../x`, `op://Dev Keys`, `Private?x`, `Private/../Dev Keys`, `Private\nDev Keys`, `Private\r` and an empty file. A
  valid other name (`Dev Keys`) is followed, including through a symlink. A folder in its place falls back to the env
  value, and mode 666 is not refused. A meta line `../alpha` exits 2. A meta line `ALPHA` marked helper reads only
  `ade-secrets.ALPHA`, which does not exist. Writing `op-vault` or meta needs the owner's 0700 home, the same trust as
  the `store` file. Minor (residual 5).

### Minor residuals (none blocks)
1. The deadline kills `op` only, not its process group (`src/run.rs:129-131`). A child that `op` starts outlives the
   command, which still exits 5 on time and passes it no value.
2. A vault whose `op item list` is over 1 MiB (with the stand-in's format: 968,893 bytes at 2000 items, refused at
   2501) makes `set` and the missing-item path exit 5 with "1Password is locked or not signed in"
   (`src/run.rs:149`, `src/store.rs:510`). It fails closed with a misleading message. `get` is unaffected.
3. The deadline applies to each `op` call, as the story says, so `get` of a missing item can take up to 3x
   `ADE_SECRETS_OP_TIMEOUT`.
4. `get` and `copy` install no signal catch, so a SIGTERM to `ade-secrets` while it waits orphans `op`. The vault
   screen's reveal (`src/vault.rs:487-488`) turns a 1Password message into "could not read <name>".
5. `op-vault` has no mode or owner check of its own; the home folder's 0700 is what guards it. `op item edit` with a
   partial template may drop fields the person added in the app; this is in the contract's "to confirm" list. C2-C4
   are still the owner's to confirm on the real `op`.
