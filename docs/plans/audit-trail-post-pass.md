# Audit trail: changes after the round-4 pass

Round 4 of the review gate passed on 36e57e0. Two changes landed after it.

| Change | Why | Files |
|---|---|---|
| Sandbox teardown retries `remove_dir_all` for up to 1 s and never panics in `Drop` | macOS CI failed `mcp_clean_writes_finished_snapshot` with ENOTEMPTY: a detached poo child was still writing state while the test removed its temp root | `tests/audit_support/mod.rs` |
| The backup check writes `backup_note`; the head check keeps `verdict_note`; text output prints both | Round 3 non-blocking P2: for a legacy unverifiable stash on a squash-landed head, the head check overwrote the backup check's explanation | `src/audit.rs`, `tests/audit.rs` |

## Invariants

- Neither check's verdict or note can hide the other's: `verdict` is the worse of the two, `backup_verdict` keeps the other, and each check owns one note field.
- Test teardown can't fail a test that passed; a directory it can't remove is reported on stderr.

## Out of scope

The concurrent `git stash push` race in `new_stash_oid` (pre-existing, round 3) goes in a follow-up PR: it needs the untracked stash built with `stash create` plus `stash store`, which is a larger change to `src/clean.rs`.

## Tests

- `head_note_does_not_replace_the_backup_note` fails without the `src/audit.rs` change and passes with it.
- `cargo test --test mcp` passed 5 runs in a row with the teardown change.
