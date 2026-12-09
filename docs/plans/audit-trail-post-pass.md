# Audit trail: changes after the round-4 pass

Round 4 of the review gate passed on 36e57e0. Two changes landed after it.

| Change | Why | Files |
|---|---|---|
| Sandbox teardown runs `poo gc` (which waits for a reaper already at work), then retries `remove_dir_all` for up to 1 s and never panics in `Drop` | macOS CI failed `mcp_clean_writes_finished_snapshot` with ENOTEMPTY: the detached `poo gc` reaper (`src/delete.rs`), spawned by every clean, was still writing state while the test removed its temp root | `tests/audit_support/mod.rs` |
| Each check owns its note: `head_note` (head reachability) and `backup_note` (stash and rescue branch). Rows with a backup check also store `head_verdict` and `backup_verdict`. Text output labels the notes `head:` and `backup:` | Round 3 non-blocking P2: for a legacy unverifiable stash on a squash-landed head, the head check overwrote the backup check's explanation. `verdict_note` also stopped describing `verdict` once the two checks were combined | `src/audit.rs`, `tests/audit.rs` |
| `audit_item` gives a `head_note` on every `unverifiable` return | Those returns were silent, so a row with an unverifiable backup blamed the backup alone | `src/audit.rs` |

## Invariants

- Neither check can hide the other: `verdict` is the worse of `head_verdict` and `backup_verdict`, both are stored, and a non-ok verdict from the milder check is counted in the summary as well.
- Test teardown can't fail a test that passed. Removal is best effort: a reaper that starts after `poo gc` returns can recreate the root, and libtest hides the stderr note on passing tests.

## Out of scope

The concurrent `git stash push` race in `new_stash_oid` (pre-existing, round 3) goes in a follow-up PR: it needs the untracked stash built with `stash create` plus `stash store`, which is a larger change to `src/clean.rs`.

## Tests

- `head_note_does_not_replace_the_backup_note` checks both notes in JSON and in `audit --text`, and fails without the `src/audit.rs` change.
- `cargo test --test mcp` passed 5 runs in a row with the teardown change.
