# Audit trail redesign after round 5

Rounds 1-5 of the review gate kept finding new sites of the same few mistakes. Each fix cleared one site and its sweep, not the class. This plan states one invariant and one enforcement point per class, so a class is closed at a single place in the code.

## Classes and the design change for each

| Class | Mistake | Design change | Enforcement point |
|---|---|---|---|
| C1 ambiguous lookup | An unreadable repo, stash, ref, backup file or index is treated as proof it is gone | Lookups that drive loss verdicts or record deletion distinguish present, absent, and unknown. An offline repository yields `repo-missing` in audit and keeps its records during pruning. List and restore report malformed lines and use valid records. Prune requires a readable, parseable index. If automatic pruning fails, the run records a note. Unreadable file backup folders are unverified and restore reports the read error. `backups forget <id>` requires confirmation and removes only the requested index record | `audit::repo_state`, `audit::check_*`, `backup::exists`, `backup::parse_index`, `backup::forget` |
| C2 checkout risk | The agent-done hook's unpushed guard is applied to the worktree item at scan time only | The hook passes its worktree as `unpushed_guard`. Admission re-reads its HEAD for every item and checks each worktree removal against its own checkout. The unpushed check runs again when checkout identity changes. Scheduled, CLI, MCP, and TUI cleans judge artifacts by tier | `clean::admit` with `CleanOptions::unpushed_guard` |
| C3 receipt errors | Errors saved in run snapshots are only counted for some run statuses | Audit counts `history-error` per snapshot item from every item note, whatever the run's status (finished, unfinished, running, pending) | `audit::scan_runs` |
| C5 recovery details | A failure or kill around a destructive step can leave a stash nobody recorded | Save the unique stash message and any planned rescue branch name to the run snapshot before `git stash push/store`. Refuse to stash if that save fails. Save the OID and recovery note before the history append and backup index write. Report both errors when stash and index writes fail. Keep snapshots with unindexed recovery past the retention limit. Dry runs skip snapshots. Audit text prints each displayed run item's recovery record | `clean::stash_worktree`, `runs::Recorder` |
| C6 label vs identity | A name (stash message, branch name) stands in for the recorded commit | Record the rescue branch's OID at creation. Audit checks that its tip contains the OID. Prune requires the tip to equal the recorded OID and checks it again during ref deletion. The stash check uses the verified stash OID. A rescue row with no recorded OID is unverifiable | `clean` rescue creation, `audit::check_rescue_branch`, `audit::check_stash`, `backup::prune_branch` |
| C9 collapsed verdicts | One scalar verdict plus side fields hides one check's result behind another's | Each row carries `checks: [{check, verdict, note}]` for applicable repo, head, stash, and rescue checks. A missing repo counts once and explains the skipped checks. The worst check supplies the row verdict. The summary counts each non-ok check and counts an all-ok row only for a completed clean. Text shows the clean status with the verdict, then one labelled line per non-ok check | `audit::audit_row`, `audit::Report::text` |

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
| Valid and malformed index lines | list and restore use valid records and report bad lines. Prune leaves all bytes and backups in place. Confirmed forget preserves every line except the requested record |
| Nested linked worktree gets an unpushed commit after the hook's scan | the hook refuses to remove the nested worktree |
| Rescue branch tip moves after indexing or during prune | prune keeps the branch and record and reports the refusal |
| Failed and refused cleans with intact backups | text shows the original status with the check verdict. The summary excludes these rows from the ok count |
| File backup folder is missing or unreadable | restore reports a read error |
| Old snapshot holds recovery absent from the backup index | snapshot retention keeps it |
| Rescue row with no recorded OID; rescue branch made, then HEAD moves and the worktree is refused | unverifiable; ok against the recorded rescue OID |
| Repo missing on a row with a stash and a rescue branch | one repo-missing check counted |

## Out of scope (tracked in the PR comment)

- Concurrent `git stash push` race in `new_stash_oid` (pre-existing).
- Selector-based `stash drop` race in `src/backup.rs` (pre-existing).
