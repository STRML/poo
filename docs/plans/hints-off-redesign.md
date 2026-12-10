# hints.enabled = false: redesign after round 4

Rounds 1-4 of the review gate kept finding cases where turning hints off changed **what the scan discovers**: cached reports kept or dropped the wrong items (C3, C4), the walker descended into hinted folders and exposed nested artifacts without their protections, registry barriers hid paths an ordinary rule would find, and incremental scans missed barriers being added or removed. Every fix to discovery opened another case.

## Design

Turning hints off changes **only what hints are allowed to do**, never how the scan walks.

| Concern | hints on | hints off |
|---|---|---|
| Walk, barriers, registry candidates, folder-hint matches | as today | **identical to hints on** (same code path, no `hints_disabled` branch in the walker, incremental walker, `artifacts_below` or registry loading) |
| Protective hint fields: `keep`, `keep_until`, cost raises, live `pid`/`process`, checkout status `active`/`keep`, `keep_paths` | honored | honored |
| Loosening hint fields: `expires`, `idle_hours`, status `done`/`abandoned`, `delete_with_owner` | honored | ignored (stripped once, where hints load) |
| `outputs` | drives discovery | still drives discovery and cost raises; its items are report-only, which removes its loosening |
| `owner` | links the item to its owner | classification takes the stronger protections from the assigned project and the hinted owner. The item's project link still identifies the assigned project, including a verified Xcode workspace. Landed status from a hinted owner adds no cleanup shortcut. |
| Items that exist only because of a hint: rule `hint.folder` or `hint.declared`; every declared output (`origin == "hint"`), including ones an ordinary rule also matches; registry candidates that the walk cannot reach (outside every root, past `max_depth`, excluded, or under `~/Library`) | cleanable by tier | **report-only**: listed with sizes, never planned or cleaned. Decided once in `build_report` from `Raw.origin` and walk reachability, stamped as `raw.report_only` before the item is built |
| Containers | as today | an item that **contains** a report-only item is report-only too, so `delete_path` on a parent can't erase it |
| Cached report | requires report schema 4 and an explicit matching `hints_enabled` | same |
| Turning hints off | no approval (pure tightening) | |
| Turning hints on | approval required | |

Enforcement points:
- `hints::without_cleanup` (or one renamed function) strips loosening fields; every place that reads a hint goes through it when `hints.enabled = false`.
- One function decides report-only for hint-only items when hints are off; plan and clean admission both refuse report-only items (admission already does).
- `load_current_report` requires schema 4 and an explicit matching `hints_enabled`.

## Deleted

The hints-off-only walk barriers: `hidden_ancestor`/`hidden_folder` and the `hints_disabled` branches in `visit`, `visit_shallow`, `walk_root`, path candidates, `artifacts_below` and the incremental replay; `|| cat.hints_disabled` in registry loading; the catalog change that disables hint rules when hints are off (`catalog.rs` ~780) and the `clean.rs` refusal that depended on it.

A change to a `.poo.json` file or to the declared registry entries triggers a full walk in either mode. The registry fingerprint uses declared paths and fields. A registered folder can disappear and reappear during an incremental scan.

## Failure matrix

| Case | Expected with hints off |
|---|---|
| `.poo.json` with `keep` on a folder containing `app/node_modules` | folder item report-only; no nested item exposed; nothing cleanable |
| Registry entry for `node_modules` beside `package.json` inside a root | the item is listed (same as hints on); loosening fields ignored; cleanable only by its ordinary tier when the ordinary rule matches, else report-only |
| Registry entry removed, then incremental scan | same result as a full scan: its descendants reappear |
| Hint added inside an indexed container, then incremental scan | full walk discovers the hint and makes the container report-only |
| Folder hint edited or deleted, or registry fields edited | full walk |
| Registered folder deleted or recreated with its entry intact | incremental scan |
| Declared deep output below `scan.max_depth`, rule `node.modules` | listed report-only, never cleaned |
| Registered path outside every root that an ordinary rule matches | report-only |
| Registered `each` child of a path rule | `hint.declared`, report-only |
| Hinted folder inside an `artifacts_below` container, or an `each` container holding a report-only item | container report-only; nothing under the hint deleted |
| Declared output replacing a git-ignored item | report-only |
| Hook scan (Force) with a declared output | not cleaned |
| Toggle while the TUI holds a report | TUI rejects the stale report on next load |
| `expires` / `idle_hours` / `done` on a hinted item | ignored; tier from ordinary signals |
| `keep`, `keep_until`, cost `data`, live pid on a hinted item | honored |
| Report written by an earlier build (older schema) | rejected; next scan rebuilds |
| Report without `hints_enabled` | rejected |
| Report built with the other hints setting | rejected |
| Assigned project differs from a protected or active hint owner | item's project link stays assigned and the owner's protection applies |
| Hints-on scan results | identical to hints-on on this branch before the redesign (keeps the mode-independent registered-path skips at `scan.rs:85`, `493`, `542`) |
| Turning hints off via CLI and MCP | no approval; turning on needs approval |

## Out of scope

Hints-on pre-existing behaviours: `roots_only` scans skip the registry; `disabled_rules = ["hint.folder"]` removes the match.

- A folder hint takes precedence over a checkout output declaration at the same path and can mask the declaration's `cost: data`.
- Classification returns early for `cost = "none"` before it checks `keep_until`.
