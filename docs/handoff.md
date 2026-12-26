# ccx: handoff guide

Written so a fresh session can continue without the original chat. Then read [architecture.md](architecture.md) and
[findings/cli-protocol.md](findings/cli-protocol.md). Open work is in [roadmap/](roadmap/README.md).

## The project

A personal Windows 11 desktop GUI for Claude Code, written in pure Rust with GPUI. It drives the official `claude` CLI
and `cswap` (https://github.com/realiti4/claude-swap) as hidden child processes. It has original branding (no
Anthropic logos or name in the app's identity).

**Headline goal (owner):** a *noticeable* difference in throughput, efficiency, quality and usage against plain Claude
Code. Judge every feature by that. Prefer changes that remove whole wasted turns over ones that shave bytes, and never
claim a gain that has not been measured.

## Hard rules (from the owner's brief; never violate)

1. Pure Rust + GPUI. No Electron, Tauri, WebView2 or other web engine, and no bundled Node. If GPUI falls short, report
   it and compare with Slint or Iced **before** switching.
2. **Never read, store, copy or transmit OAuth tokens or credential files.** Never call Anthropic's API directly or
   implement login. Auth belongs to `claude`; account management belongs to `cswap`. Never run
   `cswap list --token-status`. Don't open `~/.claude/.credentials.json` or `~/.claude-swap-backup`.
3. Don't guess CLI behaviour. Check `--help`, official docs and the claude-swap README, and record real output as
   fixtures under `fixtures/`. Scrub emails first (`<email>`).
4. **Never run commands that switch, add, remove or purge the owner's real accounts without asking**
   (`cswap switch/add/login/remove/purge/import/swap/move/auto` without dry run). Tests use mock `cswap` and `claude`.
   Live checks are limited to `cswap list --json`, `cswap status --json` and `cswap auto --once --dry-run --json`.
5. Never default to skipping permissions. Never pass `--dangerously-skip-permissions`; default mode is `default`.
6. No console windows may flash on spawn (`CREATE_NO_WINDOW`). Handle `.exe` and `.cmd` shims and paths with spaces,
   and kill the whole process tree on exit (Job Object with `KILL_ON_JOB_CLOSE`).
7. Stop after each milestone for the owner's review, with tests passing and run instructions.
8. Report anything not achievable through supported CLI behaviour and propose alternatives.
9. Private data: don't put the owner's name, email or account details into outside requests or committed docs.
10. ccx is a client for coding agents (Claude, and ChatGPT through Codex once its driver lands), not an AI of its own.
    Nothing in the UI (names, avatars, bylines, empty-state or greeting text, error wording) may present ccx as the
    assistant: replies are attributed to the agent's own name ("Claude", "ChatGPT") with a generic avatar and no
    vendor logo, and ccx branding stays on app chrome.

Commit rules (commit as you go, conventional commits) are in the repository's `CLAUDE.md`.

## Build, run, test

```powershell
cargo build --release -p ccx-app -p mock-claude
D:\ccx-target\release\ccx.exe                                      # real CLI
D:\ccx-target\release\ccx.exe --mock --scenario stream:300 --delay-ms 5   # no tokens
cargo nextest run --workspace                                      # install: cargo install cargo-nextest --locked
cargo test -p ccx-session --test real_claude -- --ignored          # opt-in, spends tokens
```

CI runs `cargo test --workspace`, which works too. Nextest runs no doc-tests (the workspace has none).

All flags are listed in [settings.md](settings.md) and at the top of `crates/ccx-app/src/main.rs`.

## Environment facts that bite

- Build output goes to D: because C: is nearly full (`.cargo/config.toml` sets `target-dir = "D:/ccx-target"`).
- The shell is Windows PowerShell 5.1 (no `&&`). Git Bash is also available.
- `$env:TEMP` is the 8.3 short path, which creates duplicate history project dirs. Canonicalise paths.
- The first run of a freshly built exe is slow (antivirus scan). Measure startup on repeat runs and say which you report.
- Memory metric: private working set,
  `(Get-Counter '\Process(<name>)\Working Set - Private').CounterSamples.CookedValue / 1MB`.
  `Process.WorkingSet64` is not the same thing.
- A running ccx locks `release\ccx.exe`; build measurements into a separate target dir.
- `gpui = "0.2.2"` from crates.io. Closures passed to `cx.processor` need explicit parameter types.

## Repository layout

```
crates/ccx-app        GPUI app `ccx.exe`: chat view (`chat/` modules), composer, markdown view, settings
crates/ccx-proto      stream-json types, parser, outgoing line builders (fixture-tested)
crates/ccx-proc       hidden spawn, Job Object, PATH/.cmd resolution, process tree, WSL wrapping
crates/ccx-session    Session (process, reader threads, EventQueue) and Transcript (pure event reducer)
crates/ccx-md         incremental markdown, block model, tree-sitter highlighting on a worker thread
crates/ccx-history    read-only history index and search, state.json, drafts, branches, speed and quality scanners
crates/ccx-index      SQLite FTS5 index over session history
crates/ccx-diff       line and word diff
crates/ccx-checkpoint file snapshots for Undo and rewind
crates/ccx-accounts   `cswap` wrapper, routing and forecast logic
crates/ccx-filter     shell output filters
crates/ccx-usage      token ledger
crates/ccx-config     safe JSON writer, permission rules, extensions inventory
crates/ccx-git        git runner, porcelain parser, commit, push, worktrees
crates/ccx-workflow   workflow spec and runner, retro signals and inbox
crates/ccx-check      failed tests run again alone, `ccx check` (cargo projects)
crates/ccx-tray       Win32 tray icon, hide/show, single instance
crates/ccx-dictate    voice dictation through the Windows speech engine
crates/ccx-log        logging
tools/                mock-claude, mock-cswap, install/release/measure scripts, spike scripts
fixtures/             recorded real output, scrubbed
proto/                M1 prototype, not in the workspace
vendor/gpui           GPUI 0.2.2 with a small change for the emoji font (vendor/README.md)
```

## Targets (release build; measure and report)

| Metric | Target | Latest |
|---|---|---|
| Cold start to usable window | < 1 s | 0.76 s: met |
| Private working set, long session, idle | < 150 MB (hard limit 250) | about 33 MB: met |
| Idle CPU | ~0 % | 1.5 to 2 % of one core: **missed** |
| Session switch with 2,000 messages | < 100 ms | not measured |
| Scroll and streaming | 60 fps | ~240 renders/s in M2; scroll not measured |
| Total idle memory including children | report | 154 to 200 MB per live `claude` |

Details in [findings/measurements.md](findings/measurements.md).

## Milestones

| ID | Scope | Status |
|---|---|---|
| M1 | Environment check, protocol findings, architecture, GPUI prototype | done |
| M2 | Single-session streaming chat | done |
| M2.5 | UI pass: theme tokens, sidebar, composer, menus, settings | done |
| M3 | Permission cards, tool cards, diffs, attachments, checkpoints, rewind | done |
| M4 | Environments, session history, search, rename, idle exit | done, owner review pending |
| M4b | Several live sessions | done |
| M5 | Accounts, auto-switch, usage-limit modal | built; real auto-switch event unverified |
| M6 | Performance pass, comparison report, installer | mostly done; idle CPU, switch and fps open |
| M7 | Start a new session from a Remote Control prompt | done, verified from a phone |
| M8 | [Side terminal](roadmap/terminal.md): Claude can read and write it; one click runs a command and sends the output | M8.0 to M8.3 built; M8.3 run with a real `claude` and a stand-in app, not yet through the window |
| M9 | [Parallel sessions](roadmap/parallel-sessions.md): several sessions in flight do not slow each other or the window down | M9.0 to M9.2 built, M9.3 dropped (parked sessions cost 0.06 ms a frame), M9.4 and M9.5 unmeasured |
| M10 | [Smaller contexts, checked results](roadmap/context-and-quality.md): fewer tokens per task and more tasks right the first time | M10.0 (no baseline yet) and M10.1 built but not measured, rest planned |
| M11 | [Agent crews](roadmap/crews.md): a group chat of agents with their own role, model and effort, where they and you mention each other | planned |
| M12 | [Backlog runner](roadmap/backlog.md): tasks run in their own worktrees while you are away, merge on a passing check and are reviewed in a batch | M12.0 built except one real-turn check; rest planned |
| M13 | [Staged plans](roadmap/staged-plans.md): each stage of an approved plan runs in a fresh session | planned |
| M15 | [Other agents](roadmap/agents.md): ChatGPT (Codex) sessions beside Claude's, with the same features where Codex allows | done: chat, plan mode, rewind, history and search, messages, guards, separate copies, several logins, retros and workflows ([design](design/agents.md)), run live ([findings](findings/m15-chatgpt-2026-12-21.md)); left: a local model that works, a measured gain |

Feature work after the milestones (X, W, Q, V series) is described in `design/`, and what is left in `roadmap/`.

## Working agreements

- Record real CLI output as scrubbed fixtures instead of describing it from memory.
- Keep commits small, with a test command that passes from a clean checkout.
- Put new facts in `findings/`, update the design doc, and keep `roadmap/` current.
- End each milestone with: what changed, how to run, test results, measured numbers against targets, unverified items,
  and whether to proceed.
- If the brief can't be met through supported CLI behaviour, write the finding down and propose alternatives before
  building a workaround.
