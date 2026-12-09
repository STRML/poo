# Audit trail redesign after round 5

Rounds 1-5 of the review gate kept finding new sites of the same few mistakes. Each fix cleared one site and its sweep, not the class. This plan states one invariant and one enforcement point per class, so a class is closed at a single place in the code.

## Classes and the design change for each

| Class | Mistake | Design change | Enforcement point |
|---|---|---|---|
| C1 ambiguous lookup | An unreadable repo, stash, ref, backup file or index is treated as proof it is gone | Every lookup whose "absent" yields a loss verdict or deletes a record returns present / absent / unknown. Only "absent" can produce `backup-missing` or `LOST` or let `backups prune`/`list` drop a record. A repo path that is not found (unmounted volume) is `repo-missing` in audit but **unknown** for record deletion. An unreadable backup index aborts prune instead of being rewritten empty; an unreadable `files` backup is unknown, not gone | `audit::repo_state`, `audit::check_*`, `backup::exists`, `backup::read_all` |
| C2 checkout risk | The agent-done hook's unpushed guard is applied to the worktree item at scan time only | **Hook-only.** The hook passes its worktree as `unpushed_guard` in the clean options. Admission re-reads that worktree's HEAD for **every** item of the run and re-runs the unpushed check whenever HEAD differs from the last checked HEAD (cache keyed by HEAD, never by run). Scheduled, CLI, MCP and TUI cleans keep judging artifacts by tier: the guard protects commits, and build output is rebuildable | `clean::admit` with `CleanOptions::unpushed_guard` |
| C3 receipt errors | Errors saved in run snapshots are only counted for some run statuses | Audit counts `history-error` per snapshot item from every item note, whatever the run's status (finished, unfinished, running, pending) | `audit::scan_runs` |
| C5 recovery details | A failure or kill around a destructive step can leave a stash nobody recorded | Before `git stash push/store`, save the unique stash message (and the rescue branch name) to the run snapshot item, and **refuse the stash if that save fails** (nothing is destroyed yet). After the stash, save the OID and recovery note to the snapshot before the history append and backup index write, and keep them when either fails. `Recorder::save` returns a Result. Runs with no snapshot (TUI, CLI preview paths) print the note, which is the record. Audit text prints each run item's recovery record | `clean::stash_worktree`, `runs::Recorder` |
| C6 label vs identity | A name (stash message, branch name) stands in for the recorded commit | Record the rescue branch's OID at creation in the recovery record. Audit checks that the branch tip still contains that OID; the stash check uses the verified OID only. A rescue row with no recorded OID is unverifiable | `clean` rescue creation, `audit::check_rescue_branch`, `audit::check_stash` |
| C9 collapsed verdicts | One scalar verdict plus side fields hides one check's result behind another's | Each row carries `checks: [{check, verdict, note}]` for repo, head, stash and rescue branch, present even when ok. A missing repo is one `repo` check (counted once), and the other checks are skipped with a note. `verdict` = the worst check; summary counts every non-ok check (counts are per check, documented in `docs/audit.md`); exit code from the worst; text prints one labelled line per non-ok check (`  head: LOST ...`, `  stash: backup-missing ...`). `worst()` stays as the one ranking; `head_verdict`, `backup_verdict`, `head_note`, `backup_note`, `verdict_note` are deleted | `audit::audit_row` |

Other fixes in this round:
- Audit text output drops `fit(…, 80)` entirely: paths, notes and reasons print in full (P2).
- Sandbox teardown runs `poo gc` (waits for a reaper at work), then retries removal for up to 1 s, and never panics in `Drop`. Best effort: a later reaper can recreate the root. (macOS CI green on 655cad9.)

## Failure matrix

| Case | Expected |
|---|---|
| Head unreachable, landing none, stash dropped | verdict LOST; checks: head LOST, stash backup-missing; counts LOST 1 and backup-missing 1; text shows both lines |
| Head ok, stash intact | checks present with head ok and stash ok, visible under `--all` |
| Rescue branch missing, stash lookup fails | checks: rescue backup-missing, stash unverifiable with note |
| Rescue branch recreated at an unrelated commit | rescue backup-missing |
| Legacy stash row (no stash_verified) | stash unverifiable with note; head still checked |
| Repo dir exists but is unreadable | repo check unverifiable, never repo-missing |
| History append fails, run interrupted before finish | run counted unfinished **and** history-error counted; exit non-zero |
| History and backup index both unwritable after a stash push | run snapshot item keeps the stash OID or message and the recovery note |
| Commit arrives in a worktree after the hook's scan, before an artifact inside it is cleaned | admission refuses that artifact (unpushed) and every later item in the checkout |
| Two LOST rows under one long parent path | text shows both full paths |
| Hook clean: commit lands in the worktree while an earlier item of it is being cleaned | every later item refused (unpushed) |
| Scheduled Standard clean: artifact in a worktree with unpushed commits, or a repo with no remote | artifact cleaned by tier (guard is hook-only) |
| Kill between `stash push` and the post-stash snapshot save | the snapshot already holds the stash message |
| Snapshot save fails before a stash | stash refused, worktree left in place |
| Repo on an unmounted volume during `backups prune` and `backups list` | records kept and listed as unknown |
| Unreadable backup index during prune | prune aborts, index untouched |
| Rescue row with no recorded OID; rescue branch made, then HEAD moves and the worktree is refused | unverifiable; ok against the recorded rescue OID |
| Repo missing on a row with a stash and a rescue branch | one repo-missing check counted |

## Out of scope (tracked in the PR comment)

- Concurrent `git stash push` race in `new_stash_oid` (pre-existing).
- Selector-based `stash drop` race in `src/backup.rs` (pre-existing).
