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
