# ccx wiki

A map of the code, kept honest by a check. Start here, then follow the links.

## Pages

| Page | What it answers |
|---|---|
| [crates.md](crates.md) | What each crate and module is for, and which crates depend on which (generated from the code) |

## Where the prose lives

The wiki does not repeat the written docs; it points at them.

- How the pieces fit together at run time: [architecture](../architecture.md)
- Rules, environment, build and test: [handoff](../handoff.md)
- Files, settings, shortcuts, flags: [settings](../settings.md)
- What each feature does and how it was built: [design](../design/features.md)
- Everything not built yet: [roadmap](../roadmap/README.md)

## GitHub wiki

`.github/workflows/wiki.yml` mirrors this folder to the repository's GitHub wiki on every push to the default branch that
touches `docs/wiki/` (README becomes Home; links to the other docs point at the files on GitHub). Edit here, never in the
wiki. One-time setup: create any first page in the repo's Wiki tab so the wiki repo exists.

## How it stays in sync with the code

- Pages marked "Generated" are written by `cargo run -p wiki` from `Cargo.toml` files and the `//!` doc comment at the
  top of each source file. Change the doc comment in the code, then regenerate; never edit those pages by hand.
- `cargo run -p wiki -- --check` fails when a generated page is stale, when a page here is not linked from this index,
  or when a link or a backticked `crates/`, `tools/` or `docs/` path in any wiki page no longer exists.
- The same check is a unit test (`tools/wiki/src/main.rs`), so `cargo test --workspace` and CI fail on drift. A new
  crate, module or doc comment shows up as a stale page until the page is regenerated and committed.
