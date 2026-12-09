# Feature gaps

## Token saving

- More filters, each from recorded output: `rg`, npm and pnpm install, docker, curl JSON. Git Bash's own `ls`, `find`
  and `grep` cannot be wrapped.
- Pipelines (`cargo test 2>&1 | tail`), and user-defined filter files. Chains with `&&`, `||` and `;` are built.
- Check that the 1-line diff context does not make Claude re-read files it would otherwise have edited from the diff
  (count `Read` calls after a filtered `git diff`, replayed from history). Until then the 26 % saving is characters only.
- Measure how many recorded Bash calls the chain support newly filters, and what it saves.
- Filtering calls allowed only by "allow for this session".
- Composer usage meter and savings popover; tool-output share by tool.
- Share of the 5-hour and weekly limits per turn and session, with its age and precision.
- Move the tip rules onto the ledger; tips for model choice from turn shape and for large pastes.
- Per-session toggles for MCP servers and built-in tools; per-session budget cap.
- X9.2 warnings for MCP toggles, CLAUDE.md or skill edits and effort changes.
- X9.3 actual keep-alive pings, with a cap and a setting (verify first).
- X9.5 lean profiles (model, effort, tools, MCP), suggested only from observed non-use, never applied silently.

## Features (X)

| ID | Missing |
|---|---|
| X1 | Fill-in form for custom variables; `{{selection}}`, `{{file}}` |
| X2 | Checkpoints as git objects (optional); grouping worktree sessions under their repo |
| X3 | Exact jump by uuid (history entries carry none) |
| X4 | Credit-billed turn detection and dollars for those only; price table; by-account breakdown; window share per turn |
| X5 | Fired-rule log; matcher fixtures from the real CLI |
| X6 | Per-session MCP toggles |
| X7 | Per-turn file state, so branches inside one session can be compared by file |
| X8 | Sessions on different accounts at once: built, real two-account check open in [accounts.md](accounts.md) |
| X10 | Compact dashboard in the sidebar header; rule editor (`route_rules` is hand-edited); forecast tuning on real series |

## Automation

- Queue: drag or Alt+Up/Down reordering.
- Drafts: a "Drafts" filter.
- Tray: status icon variants, "Pause all queues", start hidden.
- Workflows: the `git_commit` trigger; `rebuild-and-fix` as a real port of the hot-reload loop (needs a built-in check
  hook rather than a shell command).
- Retro: skill edit proposals with evals (old against new skill in a throwaway worktree); weekly spend cap.

## Interface

- Code-block wrap toggle.
- Popover for the context chip (it opens the panel).
- Ctrl+K quick switcher.

## Platforms

- **WSL:** list a distro's history in the sidebar and search (about 20 call sites use `LocalBackend::default_dir()`),
  git and checkpoints on UNC folders, a distro picker, and hooks that work inside WSL.
- **SSH backend:** needs path mapping and a way to read remote history.
