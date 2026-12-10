# Audit past cleans

Use `poo audit` to check what a clean removed, why poo admitted it, and what
has changed since. The default window is seven days.

```sh
poo audit --text
poo audit --since 24h --all --json
poo audit --since 2026-12-09 --text
```

Dates start at midnight UTC. The default report shows the summary and rows
with findings. Pass `--all` to include successful cleans and finished runs.
The exit code is `3` for `LOST`, `backup-missing`, `interrupted`, `malformed`,
`history-error`, or `history-unreadable` and `0`
otherwise. The read-only MCP tool `audit` accepts `since` and `all` and puts the
exit code in the JSON report's `exit_code` field.

| Verdict | What poo found |
| --- | --- |
| `ok` | A recorded worktree head is reachable from a Git ref, or the evidence shows its work landed. Other cleaned items qualify when they have evidence and no rebuild. |
| `LOST` | Git confirmed that the worktree head had not landed when poo cleaned it. No Git ref reaches it now. |
| `repo-missing` | The recorded repository was not found at its saved path. The volume may be offline. |
| `backup-missing` | A verified stash OID is absent from the stash list, or the rescue branch is absent or no longer contains its recorded rescue commit. Audit checks backups from failed and refused cleans too. |
| `history-error` | An item in a run snapshot records an error appending to history. |
| `history-unreadable` | Poo could not read the history file. Run snapshot findings remain in the report. |
| `unverifiable` | The available evidence leaves the outcome uncertain. Examples include an unreadable repository or a stash record with only a label. |
| `malformed` | A history line has invalid JSON or lacks a usable timestamp. The report lists its line number and includes it in every window because its date is uncertain. |
| `rebuilt` | The path contains at least half as many allocated bytes as the clean freed. The reported hours use the path's creation time or the newest file modification. |
| `running` | The clean holding the run lock is still writing this snapshot. |
| `interrupted` | A run snapshot has pending items, no finish time, and no active clean. |
| `unfinished` | All items have outcomes, and the run stopped before it saved its finish time. |

## Reading the report

Each JSON history row includes a `checks` array. A check has a `check` name,
a `verdict`, and a `note` that is a string or `null`. Worktree checks are
`repo`, `head`, `stash`, and `rescue`. The array includes each applicable check,
including successful ones. If the repository is missing or unreadable, the
`repo` check explains why audit skipped the other Git checks. Other cleans can have an `item` check, and
`rebuild` records that a cleaned path grew back.

The row's `verdict` is its most severe check. The summary counts every
non-`ok` check. The `ok` count includes one entry for each completed
clean that passed every applicable check. Failed and refused cleans keep
their original `status` and `reason` even when their backup checks pass.
Rows without applicable checks have an empty array and omit `verdict`.

Text shows the clean status, check verdict, and path, followed by one labelled line for
each check with a finding. It prints paths, notes, and reasons in full. If a
heading and path exceed 80 terminal cells, the path goes on its own line.

```text
cleaned (LOST)  ~/dev/worktrees/feature
  head: LOST
  stash: backup-missing  recorded OID is absent from the stash list
refused (ok)  ~/dev/worktrees/other
  worktree HEAD or branch changed during cleanup
```

A squash or rebase can land the same changes under a different commit ID.
For a merged PR with an unreachable head, audit counts it as landed when the
recorded PR base shows zero later commits. Other PR comparisons remain
unverifiable.
Commits merged into the local default branch, such as `main`, count as landed
even when that branch has yet to be pushed. If a worktree path came back, its
rebuild size and elapsed hours can appear alongside a Git finding. The
rebuilt total counts each current path once.

## What poo records

History rows in the state directory's `history.jsonl` include tier reasons, the
last use time, and the rule's rebuild cost. Worktree rows also capture the live
branch, head, and landing status. A refusal records its reason with zero freed
bytes. If history cannot be written, poo warns on stderr and notes the error
on the affected item in the run snapshot. `history-error` counts one per
snapshot item with that note, including in running and interrupted runs. Run
status counts such as `running` and `unfinished` are per snapshot. Audit counts refusals by reason and
lists paths that failed in at least two recorded runs. Use `poo history --all` to include refusals in history
or `poo history --status refused` to list only refusals.

Before asking Git to save a stash, poo saves its unique message and any
planned rescue branch name to the run snapshot. If the save fails, poo
refuses to stash. The snapshot adds the stash OID and recovery note before
poo updates the backup index or appends to history. A rescue branch record
includes the commit it was created at. Audit text prints recovery details
for each item in the displayed runs. Older stash or rescue records without
a verified commit remain unverifiable.

Scheduled, hook, command-line, MCP, and terminal UI cleans save their selected items in
`runs/<timestamp>-<actor>.json` before deleting them. The run snapshot records
each outcome and the free space before and after the run. The `run` field on a
history row names its matching file. Dry runs skip snapshots.
`backup.auto_prune_days` controls snapshot retention. Poo keeps a snapshot
past that age if it contains a recovery record missing from the backup index.

Schedules and agent hooks require an initial snapshot before deleting.
An `emergency` schedule can proceed with a `snapshot unwritable` warning
when free space is below its `when_free_below` threshold. Interactive CLI and
terminal cleans can also proceed with that warning. Poo retries snapshot
writes when it can associate the receipt with the run lock. If a clean stops
abruptly, the last saved snapshot can still show pending outcomes.

## Managing recovery records

`poo backups list` and `poo backups restore <id>` use valid records and
report malformed index lines. Text output prints warnings on stderr.
Successful JSON and MCP responses include a `warnings` array.

`poo backups prune` validates the entire index before deleting anything.
If backup retention fails during a clean, the clean reports the error in
its run notes. Prune keeps Git records when it cannot access the repository.
It deletes a rescue branch only if its tip still matches the recorded
commit. Audit and restore also accept descendants of that commit.

To remove a record while keeping the backup itself, run
`poo backups forget <id> --yes`. The MCP `backups` action `forget` previews
the record by default. After the user approves the preview, pass
`dry_run: false` and `approved_by_user: true`. Forget only rewrites the
index and preserves other lines, including malformed ones.
