# Feature gaps

## Token saving

- More filters, each from recorded output: `rg`, npm and pnpm install, docker, curl JSON. Git Bash's own `ls`, `find`
  and `grep` cannot be wrapped.
- User-defined filter files. Chains with `&&`, `||` and `;` and `| head|tail` pipelines are built. Open: check
  with a real CLI whether `head` / `tail` are allowed without a rule (then the allow-rule requirement can go), count
  how many recorded calls the pipelines newly filter, and whether `| grep` could be filtered safely.
- Check that the 1-line diff context does not make Claude re-read files it would otherwise have edited from the diff
  (count `Read` calls after a filtered `git diff`, replayed from history). Until then the 26 % saving is characters only.
- Measure how many recorded Bash calls the chain support newly filters, and what it saves.
- Filtering calls allowed only by "allow for this session".
- Composer usage meter and savings popover; tool-output share by tool.
- Share of the 5-hour and weekly limits per turn and session, with its age and precision.
- Move the tip rules onto the ledger; tips for model choice from turn shape and for large pastes.
- Per-session toggles for MCP servers and built-in tools; per-session budget cap.
- X9.2: measure on a real session that an MCP toggle, effort change or restart really re-reads the context (cache read
  against cache creation tokens on the next turn), then keep or drop each warning.
- X9.3 actual keep-alive pings, with a cap and a setting (verify first).
- X9.5 lean profiles (model, effort, tools, MCP), suggested only from observed non-use, never applied silently.

## Features (X)

| ID | Missing |
|---|---|
| X1 | Fill-in form for custom variables; `{{selection}}`, `{{file}}` |
| X2 | Checkpoints as git objects (optional); worktree sessions are labelled `<repo>/<name>` and listed under their repo in the folder picker (not yet checked by eye); the session list itself is not grouped by folder |
| X3 | Exact jump by uuid (history entries carry none) |
| X4 | Credit-billed turn detection and dollars for those only; price table; by-account breakdown; window share per turn |
| X5 | Fired-rule log; matcher fixtures from the real CLI |
| X6 | Per-session toggles for built-in tools and a per-session budget cap (per-session MCP lists are built); check on a real CLI whether a new session in the folder starts with a server Claude Code saved as off |
| X7 | Per-turn file state, so branches inside one session can be compared by file |
| X8 | Sessions on different accounts at once: built, real two-account check open in [accounts.md](accounts.md) |
| X10 | Compact dashboard in the sidebar header; rule editor (`route_rules` is hand-edited); forecast tuning on real series |

## Automation

Built, in [design/automation.md](../design/automation.md), and covered by tests (queue reordering, Drafts filter, tray
pause and resume, status dots, start hidden, `git_commit`, `check_first`, `rebuild-and-fix`, skill edits and their
evaluation against mock-claude, the weekly cap). Not yet checked by eye or against the real thing:

- Look at the queue drag, the Drafts link, the tray dots (blue, grey, orange) and `start_hidden` in a real window.
- Run a skill evaluation and a retro that proposes a skill edit against the real `claude` (about 3 short runs, up to
  $0.90; needs the owner's OK and a project with a skill). The judge's schema and the read-only `--tools` list are
  from `--help` and the mock, not a recorded run.
- Run `rebuild-and-fix` once end to end in ccx's own checkout (a real build and restart).
- Self-improvement measure ([finding](../findings/improvement-measure-2026-12-11.md)): the before/after figure counts
  corrections, interrupts, denials and repeated failures, not tool errors, which 16 of 22 accepted proposals targeted,
  and its baseline is taken at a friction spike. Add tool errors and waste per session as a second figure, and compare
  against the folder's long-run mean (or the sessions before the spike) instead of the newest 10 at accept time.
  A session still running at accept time counts as "after" because only its last write time is checked.
- `git_commit` looks at `HEAD` after a turn ends or a commit from ccx, so a commit made in a terminal while no turn runs
  is noticed only at the next one. A file watch on `.git` would catch it at once.

## Interface

- Code-block wrap toggle.
- Popover for the context chip (it opens the panel).

## Platforms

- **WSL:** list a distro's history in the sidebar and search (about 20 call sites use `LocalBackend::default_dir()`),
  git and checkpoints on UNC folders, a distro picker, and hooks that work inside WSL.
- **SSH backend:** needs path mapping and a way to read remote history.
