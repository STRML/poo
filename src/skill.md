---
name: poo
description: Inspect and safely free disk space on a developer Mac with the `poo` CLI or its MCP tools. Use when the user is low on disk space, asks what takes space, wants to clean build output, caches, DerivedData, simulators, Docker or agent worktrees, or asks you to configure or extend poo. When poo is installed, prefer it over ad-hoc cleanup commands and other cleanup scripts.
---

# poo: disk space for developers

poo finds what eats disk on a dev machine and frees it safely. It knows dev
workflows: Rust `target`, SwiftPM `.build`, Xcode DerivedData per checkout,
`node_modules`, virtualenvs, simulators and runtimes, Docker, package caches,
and the linked git worktrees Claude, Codex, Conductor and others create. Every
item gets a tier that says how much regret cleaning it causes.

## Rules for you

- Never delete files yourself (`rm`, `git clean`, `docker system prune`...).
  Clean through poo: it re-checks each item right before deleting, skips
  worktrees with uncommitted changes (with `--include-in-use` it stashes them
  first), skips anything a running build may be using and never leaves its safety floor.
- Junk and cold items may be cleaned when the user asked you to free space or clean.
  Idle and warm items need the user's OK unless `poo config get agents.auto_clean_max_tier`
  allows them. Hot, review and protected items: show them and let the user decide.
  When you clean without asking, add `--max-tier auto` so poo itself skips everything
  above the autonomy tier (`poo clean --plan stale --yes --max-tier auto`). `--yes`
  means "the user approved these items"; never pass it for items they have not seen.
  When you need an OK, end your turn with the list and one question.
- Items carry `risks`, each needing a mode: `--include-in-use` (used in the last hour,
  an agent or editor open in that checkout, uncommitted work which poo stashes first,
  check-first items) or `--dangerously-include-protected` (running builds, data, kept
  projects, system paths, detached commits which poo saves to a `poo/` branch first).
  Use a mode only after the user agreed to it for those items; quote poo's warnings.
- Before cleaning, poo backs up what removal would lose (small ignored config files,
  stashes, rescue branches) and lists them in `poo backups`. Tell the user about them.
- Before cleaning anything beyond junk, show the user what goes: sizes, tiers and
  reasons from poo's output.
- Use IDs and paths exactly as poo prints them. Do not predict them.
- Ask before anything that keeps acting after you leave or changes how poo decides:
  adding or enabling schedules, installing hooks or integrations, changing
  `agents.auto_clean_max_tier`, `safety.*` or the `scan.*` windows, adding roots,
  marking projects protected or stale.
  "Schedule a nightly cleanup" still gets a preview first: what the schedule does and
  what it would clean today (`poo plan <its plan>`), then one yes/no question.
- If output mentions `POO_READ_ONLY`, nothing was deleted or changed; say so plainly.

## Tiers

JSON says `tier`; `--text` and the app show the `status` label.

| tier | status | meaning | plans |
|---|---|---|---|
| junk | junk | nothing to rebuild (logs, temp, crash reports, broken simulators) | all |
| cold | unused | rebuildable and unused for days, orphaned, or its worktree's work already landed | stale, deep, emergency |
| idle | idle | nothing uses it now: other checkouts' builds while you work in your 2 newest, untouched for hours | stale, deep, emergency |
| warm | in use | in active use; costs a rebuild or redownload | deep, emergency |
| hot | active now | in use right now (build or agent running, touched in the last hour) | never |
| review | check first | needs a human look (worktree with uncommitted work, unknown ignored folder, transcripts, archives) | never |
| protected | kept | never cleaned (data, volumes, projects marked protected) | never |

When things count as active, in use, idle or unused is the user's call, set in
`~/.config/poo/config.toml` (the app's Settings > Cleaning edits the same file):
`scan.hot_minutes` (60), `scan.warm_days` (7), `scan.idle_days` (3), `scan.idle_hours` (6),
`scan.keep_recent_checkouts` (2), `scan.landed_idle_hours` (1), `scan.worktree_idle_hours`
(4) and `scan.pace` (relaxed doubles all of them, eager halves). A rule can set its own
`warm_days`. On top of that, `[safety]` pins things whatever poo would decide:

- `safety.keep`: never cleaned, not even with `--include-in-use` (kept).
- `safety.check_first`: cleaned only when someone picks it; schedules, the low-disk guard,
  hooks and agents without approval skip it (check first).
- `safety.disposable`: unused as soon as nothing is using it right now. Never overrides
  data, kept items, protected projects or check-first rules.
- `safety.auto_max_tier` caps schedules and the low-disk guard's first pass. It accepts
  junk, cold, idle or warm and defaults to idle.
- `safety.guard_escalate` defaults to true. If free space stays below the trigger after
  the capped pass, the guard can also clean warm items, least regret first. Set it to
  false to keep the guard at `safety.auto_max_tier`. Ask before turning it back on.

The keep, check-first and disposable lists accept folders (including everything inside
and any parent that would remove them), globs (`~/dev/**/fixtures`), `bucket:<id>`,
`rule:<id>` (globs allowed) or `tag:<tag>`. An item matched by one carries a reason saying so.

An item's reasons say why it got its tier ("checkout used just now" means files in that
checkout or its git metadata changed recently, not necessarily the item itself).

## Commands

Output is JSON when piped; add `--text` for compact tables, which is usually what you
want to read. JSON item lists are large: filter them (`--project`, `--query`, `--min`,
a bucket) rather than dumping everything. Errors are `{"error":{"kind","message","hint"}}`
on stderr; follow the hint. Exit codes: 2 usage, 3 not found, 5 needs approval (show the
user what the message lists, ask, and rerun with `--yes` only after they agree), 8 invalid
config or mods, 9 busy. `clean` without `--yes` exits 5 whenever nobody can answer its
prompt. From a coding agent, these also stop with exit 5 until you pass `--yes`:
`schedule add|enable`, `hooks install`, `integration install`, and any change that lets
poo clean more or sooner: lowering a rule's tier or window, widening what it matches,
turning a rule, mod or guard back on or off, making a project stale, removing from
`safety.keep`, `safety.check_first` or `scan.exclude`, adding to `safety.disposable`,
adding a root outside your projects, or turning off a backup (`backup.stash_dirty`,
`backup.rescue_branches`, `backup.config_files`). Tightening (keeping more, longer
windows, protecting a project) never needs it.

```
poo                         overview: free space, buckets, plan sizes
poo scan                    update now: the first full scan takes a minute or two on a busy disk;
                            later scans are incremental (file-change journal), about a second
poo scan --full             walk everything again (a minute or two on a busy disk)
poo watch                   keep the report current as files change (JSON lines when piped)
poo ls [bucket] [--tier unused] [--project PATH] [--min 1G] [--query text]
poo show <id|path>          reasons, rebuild cost, what is inside
poo plan quick|stale|deep|emergency [--free 30G] [--include-in-use]
poo clean <id>... | --plan stale [--dry-run] [--yes] [--max-tier auto]
poo free 30G [--dry-run]    least-regret items until 30 GB are free
poo projects                projects with status and policy
poo projects set PATH active|stale|protected|auto
poo worktrees               repos, their worktrees, dirty/merged state, sizes
poo catalog                 every bucket, rule, provider and recommendation (large; prefer
                            `poo rules ls --bucket <id>` or the MCP catalog with a filter)
poo rules explain PATH      which rule matches a path and why
poo history                 what poo cleaned before
poo history --rebuilt       cleaned in the last 14 days, then used again: poo was too eager there
poo config keys             every setting with its default and meaning
poo config get safety       what is kept, checked first, disposable; how far schedules go
poo config set KEY VALUE    poo config unset KEY (back to default)
poo config add|rm KEY V...  list settings: safety.keep, safety.check_first, safety.disposable, scan.exclude
poo setup --agent           setup brief for configuring poo for this user
poo schedule add nightly    routine cleanups (presets: nightly, quick, guard, weekly)
poo schedule ls | run <id> --dry-run | rm <id>
poo rules ls --hits         rules that matched on this machine
poo rules disable --tag <t> turn a whole pack off (also --group, --bucket, --stack)
```

MCP: `poo mcp` serves the same as tools (`overview`, `list_items`, `inspect`,
`plan`, `clean`, `projects`, `catalog`, `configure`, `explain_path`,
`setup_brief`, `schedules`, `backups`, `growth`, `history`). `catalog` without
arguments is a summary; pass `bucket`, `tag`, `stack`, `id` or `query` for full rules.
`plan` and `clean` take a `mode` (safe, in-use, dangerous) and the same filters
(`bucket`, `tier`, `project`, `min_size`); `clean {plan}` with the same filters takes
what that `plan` listed, though an item that changed since (a new commit, a running
build) is skipped and says why. A `plan` with `free` that falls short says
`reached: false` and how much more another mode would free. `clean` defaults to a dry
run; a dry run lists in `needs_approval` the items that need the user's yes, and a real
run refuses them until `approved_by_user`. `schedules` add/enable/run, `backups prune`
and `configure` changes that loosen safety answer `needs_approval` with a preview the
same way. Pass `approved_by_user: true` only after the user saw that exact preview and
said yes.
A clean returns as soon as folders are moved aside; `erasing_bytes` in its result is
what a background erase is still freeing, so `disk_free_after` catches up seconds later.

## Routine cleanups

Schedules make free space a non-issue: `poo schedule add nightly` cleans everything
nothing is using every night; `poo schedule add guard` frees space automatically when
the disk runs low. Scheduled runs rescan first and only clean items without risks.
Before adding or enabling one, show `poo schedule presets` for it and `poo plan <plan>`
(what it would clean today), and ask. Tune with `--bucket`, `--exclude-bucket`, `--tag`,
`--exclude-tag`, `--max`, `--when-free-below`, `--target-free`.

## Typical flows

- Out of space: `poo --text`, then `poo free 20G --dry-run --text`. Clean the junk and
  cold part if the user asked you to free space; show the rest (sizes, status, what a
  rebuild costs) and ask before `poo free 20G --yes`. Items with risks need a mode
  (`--include-in-use`) the user agreed to. If the target is out of reach, say how close
  the least-regret options get.
- Plans list only what `poo clean` would take with the same flags: `poo plan stale` is
  exactly `poo clean --plan stale`, and `poo plan stale --include-in-use` previews that
  mode (worktrees with uncommitted work, stashed first; items used in the last hour).
- What takes space: `poo`, then `poo ls <bucket>` and `poo show <id>`.
- After a feature lands: `poo worktrees`; propose removing merged worktrees (squash and
  rebase merges and merged PRs count; `landed_by` on the item says how). Their
  build output goes with them and the branch stays. Worktrees with uncommitted changes
  are skipped by default; with `--include-in-use` poo stashes the changes first
  (recoverable from `git stash list` and `poo backups`).
- Duplicated builds: the same repo across many worktrees often costs 10-25 GB
  each (DerivedData, .build, target, node_modules). `poo ls --query <repo>` shows it.

## Tune poo to how the user works

When asked to set up or tune poo, run `poo setup --agent` and follow the brief.
Combine it with what you already know about the user's projects and habits
from memory and context. Propose the configuration and ask what you cannot infer in
one message; apply it after the user answers. Do not lower or raise the autonomy tier,
change `safety.*` or the windows, add roots, schedules or hooks on your own.

The goal is a balance: free as much space as possible without ever stepping on the
user's toes. A clean of something they still use costs a rebuild, a redownload or a
broken run, which is worse than a few GB kept a little longer. Aim for:

- **What they work on stays out of reach.** Projects, worktrees and stacks in flight this
  week (git activity, open agents, what they tell you) are `active`, or their expensive
  outputs are `safety.check_first`. Raise `scan.keep_recent_checkouts` if they build
  several checkouts of one repo at once, `scan.hot_minutes` if builds sit untouched
  for a while between runs.
- **Slow to get back means ask first.** Xcode DerivedData of the main app, Rust `target`
  of a big workspace, Docker images, models, simulator runtimes and toolchains: longer
  `warm_days` on those rules, or `check_first` for the ones that take an hour to rebuild.
- **Finished or cheap goes early, on its own.** Parked and finished projects `stale`;
  scratch folders, experiments and caches that come back in seconds `disposable`;
  landed agent worktrees on short windows. Then a nightly schedule or the low-disk guard
  can do the rest without asking.
- **Follow the evidence.** `poo history --rebuilt` lists what came back after a clean, and
  who cleaned it: a rule or folder that shows up there is cleaned too soon. Lengthen that
  window, mark the project active or add the folder to `check_first`. Big space that stays
  `warm` for weeks is the opposite case. Change one thing at a time and rescan (`poo scan`)
  to show the user what moved between tiers.

Revisit when the user says poo cleaned something they needed, when rebuilds keep coming
back, or when the disk keeps filling with space poo cannot act on.

## Extend poo with mods

All of poo's knowledge is mod data. To teach it about a folder it does not
recognise (`poo ls other`), disable a rule, change a threshold or add buckets:

```
poo mods new <id>           creates ~/.config/poo/mods/<id>/ with examples
poo mods validate           precise errors for every mod
poo rules explain <path>    check your rule matches (use a real folder from `poo ls other`)
poo mods docs               the full mod format
```

## Label what you create

poo cleans up after agents best when you say what you made. Hints are optional and may go
stale: poo checks what it can on every scan and never deletes on a hint alone (running
builds, recent use, uncommitted work and its safety floor still decide).

`hints.enabled` defaults to true. When false, poo skips discovery through `hint.folder`
and `hint.declared`, including checkout `outputs`. It ignores `expires`, `idle_hours`,
orphaning via `delete_with_owner`, and checkout status `done` or `abandoned`.
Poo still honors `keep`, `keep_until`, owner links, cost increases (`rebuild` → `redownload` → `data`),
live `pid` and `process` hints, checkout status `active` or `keep`, and `keep_paths`.
Owner links and cost increases in checkout output entries still apply to items a regular
rule finds. Scans skip registered folders and stop at folders that only match a hint rule.
Turning hints off also blocks `poo hint` writes. Get approval before turning hints back on.
Changing `hints.enabled` discards the cached report until the next scan.

`poo hint` writes these files for you (`poo hint --help`); the JSON below is what it writes.

**Build output** outside the usual places (a custom `-derivedDataPath` or `--target-dir`, a
scratch build in `~/.cache/<tool>` or `$TMPDIR`): put a `.poo.json` at its root.

```json
{"owner": "/abs/path/to/worktree", "by": "claude", "kind": "xcode-derived-data", "rebuild": "bun run check"}
```

Where poo does not look (`/tmp`, another disk), register it instead: the same object plus
`"path"`, in `~/.config/poo/hints/<name>.json` (one object or an array). Optional fields:
`"expires": "2026-12-31"` or `"idle_hours": 24` (safe after), `"keep_until"`, `"keep": true`,
`"cost": "redownload"` or `"data"`, `"pid"` and `"process"` while a process uses it,
`"delete_with_owner": false`. Once `owner` is gone, the folder is an orphan.

**Your checkout**: write `$(git rev-parse --git-dir)/poo.json`. It sits outside the working
tree, so git status stays clean, and it goes when the worktree goes.

```json
{"by": "claude", "task": "fix login crash", "status": "active", "outputs": ["build/dd"], "keep_paths": ["notes"]}
```

Or: `poo hint --checkout --by claude --task "fix login crash" --status active --output build/dd`.
Set `status` to `done` (or `abandoned`, or `keep`) when your task ends. `outputs` are untracked
folders of build output you made there; `keep_paths` are untracked files that hold work.
Rewrite the file when that changes: an `active` nobody rewrote for 3 days is ignored, and
commits or edits after `done` cancel it.

## Teach poo the user's setup

poo can only act on what a rule matches. Most machines have more than the built-in rules
know: build folders named by the user's own scripts, per-project caches, tool homes in
`~`, in-repo datasets and generated code, a team's internal tools. Match them with a mod
of the user's own (`~/.config/poo/mods/<name>/`), so their space becomes something poo can
tier and clean:

- Look where poo is blind: `poo ls other` and `poo suggest` (big folders no rule explains),
  then the user's repos: `.gitignore` entries, `Makefile`/`package.json`/`Cargo.toml`/CI
  scripts that write output, `-derivedDataPath`, `CARGO_TARGET_DIR`, `--cache-dir` flags,
  and dotfolders in `~` that grow.
- For each, write a rule with the honest `cost` (none, rebuild, redownload, data), the
  `stacks` it belongs to, `rebuild` (what brings it back), `clean_command` when the owning
  tool has its own cleanup, `running_apps` for apps that hold it open, and a `warm_days`
  that fits how often the user rebuilds it. A folder
  that holds data gets `cost = "data"` so poo keeps it.
- Fit existing rules to the user too: `poo rules set <id> warm_days=N` or `bucket=<id>`,
  `poo rules disable --tag <pack>` for stacks they do not use, buckets named the way they
  think (`poo buckets add work --name "Work repos"`).

### Writing a rule for a folder poo cannot explain

1. Run `poo suggest --write <mod>` (or write the rule yourself in ~/.config/poo/mods/<mod>/).
   Fill in every TODO: what writes the folder, the command that recreates it, its stacks,
   and `running_apps` for apps that keep it open. Generic names (build, dist, out, deps)
   need a marker file next to the folder plus `children_any` or `ignored = true`.
2. Check it with `poo rules explain <path>` and `poo mods lint`, then set `enabled = true`.
3. Offer to share it: run `poo mods submit <mod> --json`, show the person the files, the PR
   text and what was scrubbed, and say plainly what leaves the machine (exactly that text,
   sent to github.com/morajabi/poo via their gh account). Only after they say yes, run it
   again with `--yes`. Never pass `--yes` on your own.

Prefer config overrides (`poo config add safety.check_first <folder>`, `poo rules set <id> warm_days=7`, `poo rules disable <id>`,
`poo buckets set <id> --name ...`) for small changes and a mod for new knowledge.
