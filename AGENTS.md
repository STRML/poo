# Working on poo

- `src/` is the Rust engine and CLI (`poo`), including the MCP server (`src/mcp.rs`).
  `app/` is the SwiftUI menu bar and window app; it only talks to the CLI.
- All knowledge lives in `rules/core/*.toml` (the built-in mod). Prefer adding or
  fixing rules there over special cases in code. New behavior that rules cannot
  express becomes a provider (`src/providers/`) that rules opt into.
- The safety floor is in `src/clean.rs::floor_check`. Never weaken it from a mod or
  config path. Its single exception: below a root from the user's own config file that sits
  on a mounted non-boot volume (`/Volumes/<name>/...`, see `safe_configured_roots`), standard
  mode cleans as it does in home, two or more levels down, with every other check intact.
- The JSON shapes in `src/model.rs` are a contract with the app (`app/Sources/Poo/Model.swift`)
  and agents. Additive changes only; bump `SCHEMA` for breaking ones.
- Test against real disks read-only: `POO_HOME=$(mktemp -d) cargo run --release -- scan`.
  For deletion tests, build a sandbox in `$TMPDIR`, use a fresh `POO_HOME`, and run
  `poo scan --root <sandbox>`: it walks only that folder (no global caches, no providers).
  Clean sandbox items by id; never `clean --plan`, which works from the whole report.
- `cargo test`, `cargo run -- mods validate --text`, `swift build --package-path app`.
- App text is localized (de, es, fr, it, ja, ko, pt-BR, ru, zh-Hans, zh-Hant). Write UI text as
  `Text("...")`, or `String(localized: "...")` when it is built as a `String`. Counts get one
  plural key (`"\(n) items"`), never `item\(n == 1 ? "" : "s")`. After changing text, run
  `scripts/sync-strings.sh` and translate the new entries in `app/Resources/Localizable.xcstrings`;
  `scripts/check-strings.py` (in CI) fails on a missing translation or placeholder, and CI fails
  when the catalog is out of sync with the code. Bucket and plan names and descriptions from
  `rules/core/*.toml` are translated by hand in `app/Resources/Core.xcstrings`, keyed by their
  English text (show them with `displayName` / `displayDescription`); change one there too.
- Commit messages are lowercase and scoped: `rules: ...`, `cli: ...`, `app: ...`.
