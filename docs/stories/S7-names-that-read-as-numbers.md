# S7: names that read as the same number stay two entries

Status: **Draft** (owner, 2026-12-07: "all recommended", on S6's review, which proposed this story; the owner
approves this text before it is built). Depends on S6 (the binary half of each test). Risk: **high** (access: a
value never marked `--helper` reaches the key helper under claude). Review: the build's thorough review plus one
adversarial pass on the stronger model; at most one fix round. Verification: `bash tests/run.sh`.

## Today
The script finds an entry's line in `meta` with awk. awk compares two fields that both look like numbers *as numbers*,
so the names `1`, `1.0`, `01` and `1e0` are one entry to the script, though the store keeps each value apart. S6's
adversarial pass showed the harm: `set 1.0 --helper`, then `set 1` (no `--helper`), leaves one meta line, `1 ... yes`,
and `get 1` under claude serves the value that was never marked `--helper`. The Rust binary compares bytes and refuses
(exit 3); nothing pins the difference.

```
bin/ade-secrets:163-176 (at 2932b2f)
same_but_case() {
  [ -f "$META" ] || return 1
  awk -F'\t' -v n="$1" -v s="$STORE" '$2 == s && $1 != n && tolower($1) == tolower(n) { print $1; f = 1; exit } END { exit !f }' "$META"
}
meta_line() { [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '$1 == n && $2 == s { print; f = 1; exit } END { exit !f }' "$META"; }
meta_field() { printf '%s\n' "$1" | cut -f "$2"; }
meta_put() { # name store kind used-by created rotated helper
  local tmp="$META.tmp.$$"
  { [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '!($1 == n && $2 == s)' "$META"
    printf '%s\t%s\t%s\t%s\t%s\t%s\t%s\n' "$@"; } > "$tmp" && mv "$tmp" "$META"
}
meta_del() {
  local tmp="$META.tmp.$$"
  [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '!($1 == n && $2 == s)' "$META" > "$tmp" && mv "$tmp" "$META"
}
```

## Change
Compare names as text: `x""` makes awk treat a field as a string.

```diff
-  awk -F'\t' -v n="$1" -v s="$STORE" '$2 == s && $1 != n && tolower($1) == tolower(n) { print $1; f = 1; exit } END { exit !f }' "$META"
+  awk -F'\t' -v n="$1" -v s="$STORE" '$2 == s && $1"" != n"" && tolower($1) == tolower(n) { print $1; f = 1; exit } END { exit !f }' "$META"
-meta_line() { [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '$1 == n && $2 == s { print; f = 1; exit } END { exit !f }' "$META"; }
+meta_line() { [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '$1"" == n"" && $2 == s { print; f = 1; exit } END { exit !f }' "$META"; }
-  { [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '!($1 == n && $2 == s)' "$META"
+  { [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '!($1"" == n"" && $2 == s)' "$META"
-  [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '!($1 == n && $2 == s)' "$META" > "$tmp" && mv "$tmp" "$META"
+  [ -f "$META" ] && awk -F'\t' -v n="$1" -v s="$2" '!($1"" == n"" && $2 == s)' "$META" > "$tmp" && mv "$tmp" "$META"
```

The store names compared with `$2 == s` are fixed words (`keychain`, `pass`, `age`), never numbers, so they stay.
`lib/vault.sh:45` and the `list` awk at `bin/ade-secrets:384` compare only the store.

A meta file already collapsed by this bug keeps one line; the other name then reads "no entry named". The fix does not
repair it: `set` on that name writes its line again.

## Acceptance criteria (each named by its test, in a new file `tests/test_numeric_names.sh`, run on the script and the binary)
1. **numeric_names_two_entries**: `set 1.0 --helper`, then `set 1`: meta holds two lines; `get 1` under claude is
   refused (exit 3) and prints nothing; `get 1.0` under claude is served.
2. **numeric_names_forget_one**: with `1`, `01` and `1e0` set, `forget 01` removes only its line; `list --names` shows `1` and
   `1e0`.
3. **numeric_names_case**: with `1e2` set, `set 1E2` is refused as differing only in case (exit 2), as `abc`/`ABC` is.

## Not this story
The binary already compares bytes (S6); this story only pins it.
