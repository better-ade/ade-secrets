# S5: release 0.4.0 with its files and their checksums

Status: Ready for development (2026-11-22); AC5 added and approved 2026-12-07 (owner: "all recommended", on S6's review;
on this text: "approve all"). Risk: **high** since AC5 (secrets: who can run code inside the binary); was medium.
Depends on S3 and S4. Contract: `docs/contract-v2.md`, "Release files and version"; "To confirm" item C10. Verification
command: `bash tests/run.sh`.

## Acceptance criteria
| AC | Criterion | Test |
|---|---|---|
| 1 | The release workflow publishes `ade-secrets` and `vault.sh` as release files, and `release.json` names each with its sha256, in the form ade-cli reads (confirm C10 against the shared workflow and ade-cli's reader first) | `release_assets_listed` |
| 2 | A test fails when a file the tool needs at run time is not among the release files | `release_assets_complete` |
| 3 | `VERSION` is 0.4.0, the script's own version line matches it, and the changelog's 0.4.0 section says what contract v2 adds and what a 0.3.0 user must know | `release_version_and_notes` |
| 4 | README and `docs/contract-v2.md` say how the tool is installed from release files and checked | `release_docs` |
| 5 | On macOS the released binary ignores `DYLD_INSERT_LIBRARIES`: it is linked with a `__RESTRICT,__restrict` section or signed with the hardened runtime. The test builds a small dylib whose constructor writes a marker file, runs the binary's `list` with `DYLD_INSERT_LIBRARIES` set to it, and fails when the marker appears (and, as a control, shows the same dylib loads into an unprotected build) | `release_ignores_dyld_insert` |

## Why AC5 (2026-12-07)
S6's adversarial pass: the script runs under `/bin/bash -p`, a system binary, so macOS drops `DYLD_*` before it starts.
The Rust binary lives in the user's folders, so `DYLD_INSERT_LIBRARIES=evil.dylib ade-secrets get NAME` would run the
dylib's code inside it, past the agent guard, with the value in reach. On Linux `LD_PRELOAD` reaches the script's bash
as much as the binary, so nothing changes there; it is out of scope.

S6's "After" also gives S5 the binary's release (four builds, the README install line, removing the script). S5 is
re-planned with those before it is built.
