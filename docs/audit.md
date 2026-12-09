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
The exit code is `3` for `LOST`, `backup-missing`, or `interrupted` and `0`
otherwise. The read-only MCP tool `audit` accepts `since` and `all` and puts the
exit code in the JSON report's `exit_code` field.

| Verdict | What poo found |
| --- | --- |
| `ok` | A recorded worktree head is reachable from a Git ref, or the evidence shows its work landed. Other cleaned items qualify when they have evidence and no rebuild. |
| `LOST` | An unlanded worktree head is unreachable from every Git ref, including remote and rescue branches and the stash ref. |
| `repo-missing` | The recorded repository is gone. |
| `backup-missing` | A stash or rescue branch named in the clean history is gone. |
| `unverifiable` | The history row predates evidence, or poo could not check the recorded Git state. |
| `rebuilt` | The path contains at least half as many allocated bytes as the clean freed. The reported hours use the path's creation time or the newest file modification. |
| `running` | The clean holding the run lock is still writing this snapshot. |
| `interrupted` | A run snapshot has pending items, no finish time, and no active clean. |

A squash or rebase can land the same changes under a different commit ID.
For a merged PR, later local commits still need a Git ref that reaches them.
Commits merged into the local default branch, such as `main`, count as landed
even when that branch has yet to be pushed. If a worktree path came back, its
rebuild size and elapsed hours can appear alongside a Git finding. The
rebuilt total counts each current path once.

## What poo records

History rows in the state directory's `history.jsonl` include tier reasons, the
last use time, and the rule's rebuild cost. Worktree rows also capture the live
branch, head, and landing status. A refusal records its reason with zero freed
bytes. The audit counts refusals by reason and lists paths that failed in at
least two recorded runs. Use `poo history --all` to include refusals in history
or `poo history --status refused` to list only refusals.

Scheduled, hook, command-line, MCP, and terminal UI cleans save their selected items in
`runs/<timestamp>-<actor>.json` before deleting them. The run snapshot records
each outcome and the free space before and after the run. The `run` field on a
history row names its matching file. `backup.auto_prune_days` controls how
long poo retains snapshots.

Schedules and agent hooks require an initial snapshot before deleting. The
emergency guard and interactive CLI and terminal cleans can proceed with a
`snapshot unwritable` warning. Poo retries failed writes and saves the
complete snapshot when the clean finishes. If a clean stops abruptly, the
last saved snapshot can still show pending outcomes.
