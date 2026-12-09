# Audit past cleans

Use `poo audit` to check what a clean removed, why poo admitted it, and what
has changed since. The default window is seven days.

```sh
poo audit --text
poo audit --since 24h --json
poo audit --since 2026-12-09 --text
```

Dates start at midnight UTC. The exit code is `3` when the audit finds a
`LOST` item or an interrupted run. A completed audit with neither finding
returns `0`. The read-only MCP tool `audit` accepts the same `since` value and
returns the JSON report with an `exit_code` field.

| Verdict | What poo found |
| --- | --- |
| `ok` | A recorded worktree head is reachable from a Git ref, or the evidence shows its work landed. Other cleaned items qualify when they have evidence and no rebuild. |
| `LOST` | An unlanded worktree head is unreachable from every Git ref, including remote and rescue branches and the stash ref. |
| `repo-missing` | The recorded repository is gone. |
| `unverifiable` | The history row predates evidence, or poo could not check the recorded Git state. |
| `rebuilt` | The path contains at least half as many allocated bytes as the clean freed. The reported hours use the path's creation time or the newest file modification. |
| `interrupted` | A run snapshot has pending items and no finish time. |

A squash or rebase can land the same changes under a different commit ID.
Poo keeps the landed verdict when the original head goes away. If a worktree
path came back, its rebuild size and elapsed hours can appear alongside a Git
finding. The rebuilt total counts each current path once.

## What poo records

History rows in the state directory's `history.jsonl` include tier reasons, the
last use time, and the rule's rebuild cost. Worktree rows also capture the live
branch, head, and landing status. A refusal records its reason with zero freed
bytes. The audit counts refusals by reason and lists paths that failed in at
least two recorded runs.

Scheduled, hook, and command-line cleans save their selected items in
`runs/<timestamp>-<actor>.json` before deleting them. The run snapshot records
each outcome and the free space before and after the run. The `run` field on a
history row names its matching file. `backup.auto_prune_days` controls how
long poo retains snapshots.

If poo cannot save the initial snapshot, the clean stops before deleting an
item. A low-disk guard continues and records `snapshot unwritable` in its
message and scheduler log. If storage fails while a clean is underway, the
last saved snapshot preserves pending outcomes for the audit.
