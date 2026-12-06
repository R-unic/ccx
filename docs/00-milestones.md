# ccx: milestone handoff guide

Read this first, then `01-findings.md` (verified CLI facts) and `02-architecture.md` (design).
Written so a fresh session can pick up at the next unfinished milestone without the original chat.

## 0. Project in one paragraph

A personal Windows 11 desktop GUI for Claude Code, written in pure Rust with GPUI. It drives the official `claude` CLI
and `cswap` (https://github.com/realiti4/claude-swap) as hidden child processes. It should feel like the Claude Code
desktop app but be faster, switch accounts, and preserve sessions. Working name `ccx`, with original branding (no
Anthropic logos or name in the app's identity). Personal use only, so no distribution features. The owner's PC is a
Ryzen 5 5600X, RTX 3060 Ti, 16 GB RAM, Windows 11 Home.

## 1. Hard rules (never violate; they come from the owner's brief)

1. Pure Rust + GPUI. No Electron, Tauri, WebView2 or other web engine, and no bundled Node.
   If GPUI falls short, report it and compare with Slint or Iced **before** switching.
2. **Never read, store, copy or transmit OAuth tokens or credential files.** Never call Anthropic's API directly or
   implement login. Auth belongs to `claude`; account management belongs to `cswap`.
   Never run `cswap list --token-status`. Don't open `~/.claude/.credentials.json` or `~/.claude-swap-backup`.
3. Don't guess CLI behaviour. Check `--help`, official docs and the claude-swap README, and record real output as
   fixtures under `fixtures/`. Scrub emails first (`<email>`).
4. **Never run commands that switch, add, remove or purge the owner's real accounts without asking.** That covers
   `cswap switch/add/login/remove/purge/import/swap/move/auto` (non-dry-run). Tests use mock `cswap`/`claude`.
   Live checks are limited to `cswap list --json`, `cswap status --json` and `cswap auto --once --dry-run --json`.
5. Never default to skipping permissions. Never pass `--dangerously-skip-permissions`; default mode is `default`.
6. No console windows may flash on spawn (`CREATE_NO_WINDOW`). Handle `.exe` and `.cmd` shims and paths with
   spaces, and kill the whole process tree on exit (Job Object with `KILL_ON_JOB_CLOSE`).
7. Stop after each milestone for the owner's review, with tests passing and run instructions.
8. Report anything not achievable through supported CLI behaviour and propose alternatives.
9. Private data: don't put the owner's name, email or account details into outside requests or committed docs.

## 2. Environment facts that bite

- Build output must go to D: (C: has ~3.9 GB free): `$env:CARGO_TARGET_DIR = "D:\ccx-target"`.
  The workspace needs a `.cargo/config.toml` with `[build] target-dir = "D:/ccx-target"` so nobody forgets.
- Shell is Windows PowerShell 5.1 (no `&&`). Git Bash is also available.
- `$env:TEMP` is the 8.3 short path, which creates duplicate history project dirs. Canonicalise paths.
- First run of a freshly built exe was slow (2.4 s, antivirus scan), then 0.66 s. Measure startup on repeat runs
  and say which one you reported.
- `gpui = "0.2.2"` (crates.io) builds on stable Rust 1.98. A clean release build is ~3m20s.
  Useful API (verified compiles): `Application::new().run`, `cx.open_window`, `ListState::new(count, ListAlignment, overdraw)`,
  `list(state, render_item)`, `ListState::splice`, `StyledText::with_highlights`, `cx.processor(...)`.
  Closures passed to `cx.processor` need explicit parameter types.
- Memory metric to use (private working set):
  `(Get-Counter '\Process(<name>)\Working Set - Private').CounterSamples.CookedValue / 1MB`.
  `Process.WorkingSet64` is not the same thing. State which one you used.
- Official Claude desktop app is installed and is the comparison baseline (M6).

## 3. Repository layout (updated 2026-12-05)

```
Cargo.toml, .cargo/config.toml     workspace (target dir on D:)
crates/ccx-proto      stream-json types + parser + outgoing line builders (fixture-tested)
crates/ccx-proc       hidden spawn, Job Object (KILL_ON_JOB_CLOSE), PATH/.cmd resolution, process-tree helpers
crates/ccx-md         incremental markdown, block model, tree-sitter highlighting on a worker thread
crates/ccx-session    Session (process + reader threads + EventQueue) and Transcript (pure event reducer)
crates/ccx-history    read-only history index, search, state.json, drafts; holds the `Backend` trait (no separate ccx-backend crate)
crates/ccx-diff, ccx-checkpoint   line/word diff; file snapshots for Undo and rewind
crates/ccx-accounts   `cswap list/status/auto --json` wrapper (M5)
crates/ccx-filter, ccx-usage, ccx-log   output filter, token ledger, logging (see `03`)
crates/ccx-tray       Win32 tray icon, hide/show, single instance (W3)
crates/ccx-workflow   workflow spec/runner (wired into the app: Workflows page, triggers, budget guard) and the retro signals/inbox (W5, W6)
crates/ccx-config     safe JSON writer for Claude's settings files (X5, X6)
crates/ccx-git        git runner, porcelain parser, commit, push, worktrees (X2)
crates/ccx-index      SQLite FTS5 index over session history (X3, X4)
crates/ccx-dictate    voice dictation through the Windows speech engine
crates/ccx-app        GPUI app `ccx.exe`: chat view (`chat/` modules), composer, markdown view, settings
tools/mock-claude, tools/mock-cswap   replay fixtures + control protocol (`simple`, `perm_allow`, `perm_deny`, `perm_edit`, `interrupt`, `error`, `image`, `ask`, `limit`, `stream:N`, ...)
tools/install.ps1, measure.ps1, make-icon.ps1   per-user install, measurements, icon generation
fixtures/claude, cswap, filter   recorded real output (scrubbed)
proto/                M1 prototype, excluded from the workspace
```
Run: `cargo build --release -p ccx-app -p mock-claude`, then `D:\ccx-target\release\ccx.exe` (real CLI) or
`ccx.exe --mock --scenario stream:300 --delay-ms 5` (no tokens). Options are listed at the top of `crates/ccx-app/src/main.rs`.
Tests: `cargo test --workspace` (about 450 tests as of 2026-12-06, all passing; `chat::tests::remote_prompt_starts_a_parked_session_with_the_parents_mode` timed out once under full-suite load and passes alone). Opt-in real-CLI test: `cargo test -p ccx-session --test real_claude -- --ignored`.

## 4. Verified protocol cheat sheet (details in 01-findings.md)

- Spawn: `claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages --permission-prompt-tool stdio --permission-mode default [--model X] [--resume ID]`.
  Keep stdin open between turns; EOF ends the process.
- Send user turn: `{"type":"user","message":{"role":"user","content":[{"type":"text","text":"…"}]}}`.
- Output types: `system` (`init`, `status`, `post_turn_summary`, …), `stream_event` (raw SSE under `.event`), `assistant`,
  `user` (tool results), `rate_limit_event`, `result` (`success` / `error_during_execution`), `control_request`.
- Permission: CLI sends `control_request` / `can_use_tool` (tool_name, input, tool_use_id, permission_suggestions).
  Reply with `control_response` `{subtype:"success", request_id, response:{behavior:"allow", updatedInput}}` or
  `{behavior:"deny", message}`.
- Interrupt: `control_request` with `{"subtype":"interrupt"}`; process survives.
- Initialize: `control_request` with `{"subtype":"initialize"}` returns the slash command list.
- History: `~/.claude/projects/<cwd with : \ / . → ->/<session-id>.jsonl`, read-only.
- cswap JSON: `list --json` / `status --json` (schemaVersion 1). `auto --json` emits one event per line (`poll`, `no-switch`, …);
  exit code encodes the outcome (2 was `no-switch`/stale usage). Usage refresh can 429, so show `usageAgeSeconds`.

Verified in M2: `--resume` round trip (`fixtures/claude/resume.jsonl`).
Verified since (see `01-findings.md`): `set_model` / `set_permission_mode`, image content blocks, session rename
(`custom-title` lines), `--resume-session-at` + `--fork-session`, `UserPromptSubmit` hook blocking.
Still unverified (verify and record a fixture before relying on it): `--replay-user-messages`, whether a live `claude`
notices swapped credentials, the `cswap auto` event names for a real switch (use the mock + README), the full
`cswap auto` exit-code table, and whether `UserPromptSubmit` fires for prompts typed in a Remote Control client.

## 5. Targets (release build; measure and report, don't claim)

| Metric | Target |
|---|---|
| Cold start to usable window | < 1 s |
| Session switch with 2,000-message history | < 100 ms |
| Scroll and streaming | 60 fps |
| App idle private working set, long session open | < 150 MB (hard limit 250 MB) |
| Total idle memory incl. child processes | report it; idle-exit `claude` after a short timeout (not while busy or awaiting permission), respawn with `--resume` |
| Idle CPU | ~0 % |

Techniques: virtualized lists, per-frame batching of stream events, incremental markdown (never re-parse finished blocks),
highlighting off the main thread, lazy history, bounded caches for off-screen messages and images.
M1 baseline (prototype, no highlighting): 32–37 MB, 0.66 s warm start, 34–38 renders/s (timer-limited, see findings).

## 6. Milestones

Status legend: DONE / NEXT / TODO.

### M1: Environment check, protocol findings, architecture plan: **DONE**
Delivered: `01-findings.md`, `02-architecture.md`, fixtures, GPUI prototype and measurements. Verdict: GPUI viable.
Not delivered, deliberately: automated tests (no code worth testing yet).

### M2: Single-session streaming chat: **DONE** (see `01-findings.md`, "M2 notes")
Scope
- Workspace split per `02-architecture.md`: `ccx-proto` (types/parser), `ccx-proc` (hidden spawn, Job Object, `.cmd`
  shim resolution), `ccx-session` (`SessionActor`), `ccx-md` (incremental markdown), `ccx-app` (GPUI). Start with the minimum
  crates, and split more later only if it helps.
- `tools/mock-claude`: replays `fixtures/claude/*.jsonl` over stdin/stdout and speaks the control protocol.
- UI: transcript list, composer (multi-line, Enter sends, Shift+Enter newline), streaming markdown with code highlighting,
  interrupt (Esc and a button), model picker, permission-mode picker (spawn-time is fine for now). Image/file attach may land
  here or in M3, so decide and write it down.
- Frame-driven batching (drain the delta queue once per frame; no timers), one `splice` per frame.
- Choose the highlighter (tree-sitter vs syntect) **by measuring memory**, and run it on a worker thread.
- Verify and fixture the `--resume` round trip (a real tiny haiku run is fine).
Acceptance
- `cargo test` passes: parser tests over every fixture, spawn/kill-tree test (no orphan `claude.exe`), no console flash
  (check via a spawn test that asserts the creation flags and a manual look).
- Real chat works against the real `claude` (haiku, tiny prompts) and against `mock-claude`.
- Re-measure: cold start, fps while streaming, private working set with 2,000 messages loaded and highlighting on.
- Report numbers against targets, and any miss with a proposal.

### M2.5: UI pass: **IN PROGRESS** (inserted before M3)
Done: U1 tokens (`Theme` with dark + light, orange accent, contrast floors and gentle surface steps enforced by tests in `theme.rs`), `settings.json` persistence (theme, sidebar), collapsible sidebar (Ctrl+B) with current-session status and a Dark/Light switch (Ctrl+Shift+L). Also done: model and permission-mode chips moved to a status row under the composer, simplified top bar, home empty state with a placeholder mark, Shift+Tab cycles permission mode, Ctrl+L focuses the composer. Checked once by screenshot (dark, mock). Also done (U4): `/` command menu (list from the `initialize` request, only at message start) and `@` file mentions (background, gitignore-aware index, quotes paths with spaces), fuzzy ranked, Up/Down/Enter/Tab/Esc/click (`menu.rs`, unit tests + a GPUI test). Also done: model and mode chips open popovers (Esc closes), top bar with the session title (first prompt) and environment chip, right context panel (Ctrl+Shift+B: Environment, plan usage bars, last turn), settings modal (Ctrl+, : left nav, search box, persisted in `settings.json`; twelve pages as of 2026-12-06: Appearance, Accounts, Window, Usage, Notifications, Privacy, Plugins (read-only, from `system/init`), Permissions (X5), Extensions (X6), Code (session defaults, live-session cap `max_live`, efficiency and thinking switches), Help, About (versions, updates, paths); pages in `chat/settings_pages.rs`), transcript width applied to the whole column. Checked once by screenshot (dark, mock) and by a GPUI test. Also done: transcript restyle (U3: collapsible "Thought" row, run captions such as "Read 4 files, ran 2 searches", Jump to latest pill; the code block header with Copy already existed), Outputs and Changes in the panel (from the Edited-files cards), context window % (prompt tokens of the latest API call from `message_start`, 200K or 1M; shown in the panel and as a chip in the status row), and the brand mark (`assets/brand/`: concepts in `docs/ref/brand/`, concept 1 chosen, icon regenerated in orange, mark drawn in the sidebar and home screen). Not done: light-theme and narrow-width screenshot review (U5), code-block wrap toggle, popover for the context chip (it opens the panel).
Theme tokens (dark + light, tuned so colours flow rather than everything being high-contrast), component library, sidebar shell, composer card with toolbar, restyled transcript,
slash/`@` menus and familiar shortcuts, so a Claude Code desktop user feels at home. Also an original brand mark:
a proper Windows app icon (`.ico` embedded in the exe, taskbar, title bar) and an in-app home mark. Full plan, phases and acceptance
in `04-ui-pass.md`. Later milestones add the settings screen and user themes. The token-saving work is planned in
`03-token-saving.md` (M3b, after M3).

### M3: Permissions, tool cards, diffs: **DONE**
Done so far (slice 1): permission card (allow once / allow for session using the CLI's own suggestions, with the
`bypassPermissions` suggestion dropped / deny / deny with message), pending badge in the header, Stop denies every pending
card before interrupting, expandable tool cards with generic JSON body, `ccx-diff` (line + word diff for Edit, MultiEdit,
Write), `mock-claude` scenario `perm_edit` + `MOCK_CLAUDE_RESPONSES_LOG`, tests for allow / session / deny / interrupt-while-pending.
Also fixed: text typed while a turn is busy was dropped on Enter; it is now kept.
Also done: dedicated card bodies for Read, Grep, Glob and Task/Agent (`tool_card.rs`), and a GPUI test
(`chat::tests`, gpui `test-support`) that a permission arriving while typing keeps the draft and focus and stays pending.
Image/file attach: "+" button and drag-drop, removable chips; images are sent as base64 image blocks (verified with the
real CLI, `real_image_block_is_understood`, 5 MB cap), other files as absolute paths in the text. Ctrl+V with only an image on the clipboard (PNG/JPEG/GIF/WebP) queues it as a chip (in memory, never written to disk;
gpui's Windows clipboard does not read bitmap-only CF_DIB sources). Large images are downscaled to a 1568 px longest edge before sending (`attach::downscale`, PNG stays PNG, else JPEG 85).
File checkpoints (`ccx-checkpoint`), the Edited-files card with Undo, conversation rewind (`--resume-session-at` + `--fork-session`, verified) and edit-and-resend are wired in `chat.rs`.

- Inline permission cards from `can_use_tool` (allow once / deny with message / allow-for-session via
  `permission_suggestions`). Pending permissions must survive scrolling and show a badge.
- Tool cards for Bash, Read, Edit, Write, Grep, Glob, Task and the rest. Collapsed by default, with streamed input JSON
  accumulated and parsed once at `content_block_stop`. Unknown tools get a generic JSON card.
- Diff view for Edit/Write/MultiEdit (compute with a Rust diff crate, with word-level highlights if cheap).
- Test with `mock-claude` scenarios: allow, deny, interrupt during a pending permission, a permission that arrives while
  the user is typing.
- Checkpoints and file rewind (design in `04-ui-pass.md` section 3e): snapshot files before Edit/Write/MultiEdit,
  restore on rewind and from the Edited-files card Undo; conversation rewind and edit-resend wired up end to end.
- Accept: no path where a tool runs without an explicit decision unless the mode says so, and the default mode is never
  silently changed.

### M4: Environments and session history: **DONE** (pending owner review)
Done so far: `ccx-history` crate (4 tests): `Backend` trait + `LocalBackend`, `Environment` (canonical path id), head/tail
session index (title = last `custom-title` else first prompt; lists 31 sessions incl. a 2,000-message one well under 100 ms),
cancellable full-text `search`, and `State` (pins, last env, our own session names) in `%APPDATA%\ccx\state.json`.
Rename finding: the CLI records renames as appended `custom-title` lines and `claude --name <n>` sets one at spawn; we read
them, and store ccx-made renames in `State.names` (never editing history files).
Also wired: the sidebar lists the current environment's saved sessions (background scan, newest 30); clicking one loads its text history (last 400 messages, `ccx_history::load_messages`, tool calls skipped) and resumes it with `--resume` on the next message. Not yet checked by screenshot or against a real 2,000-message session.
Also done: rename (pencil on a saved session; Enter saves, empty resets, Esc cancels; stored in `state.json` `names`, shown in the list, search hits and header; history files untouched). Also done: sidebar search box (debounced 250 ms, cancellable full-text search over all folders, hits show snippet and folder, click opens the session); pinned folders (star in the folder picker, pinned first, saved in `state.json`); the last folder is reopened when `--cwd` is not given; idle-exit (`--idle-exit SECS`, default 600, 0 = never): a live `claude` that is not busy and has no pending permission is stopped after the idle time and the next message respawns it with `--resume` (rule unit-tested, plus a GPUI test against mock-claude). Measured (synthetic 2,000-message session with tool lines, release build): list 8.6 ms + load of the last 400 messages 6.6 ms, so well under the 100 ms target for the data side; the rendering side of a switch was not timed. Not done: badges for other folders' running sessions (moved to M4b), screenshot review of the new sidebar.
- `Backend` trait (local only now). Environment = project folder, id = canonical absolute path.
  Searchable side-panel picker, pinned favourites, remembers the last one, "All", and badges on other environments'
  running or awaiting-permission sessions.
- `ccx-history`: read-only index of `~/.claude/projects/**/*.jsonl` (lazy, bounded cache, background search). List,
  resume (`--resume`), search. **Rename**: find the supported mechanism (check `claude --help`, docs, and a fixture);
  if none, store names in our own side file and say so. Never write to the CLI's history files.
- Own state (pins, last env, names) goes in `%APPDATA%\ccx\`, with no credentials anywhere near it.
- Idle policy lands here or in M6: exit idle `claude` after a timeout (unless busy or awaiting permission) and respawn with
  `--resume`. Test it with the mock.
- Accept: session switch < 100 ms with a 2,000-message history (generate a synthetic history file for the test).

### M4b: Multi-session (several live `claude` processes): **DONE** (P4 measured 2026-12-05, see `01-findings.md`)
Leaving a session parks it instead of killing it: `LiveSession` (the per-session fields, in `chat.rs`) is swapped in and
out of `ChatView` with `swap_live!`, so existing code is unchanged. Parked sessions are drained every frame through the
same `pump_session`, so a background turn keeps streaming and a permission request waits for an explicit click. Sidebar
rows show every live session with a status dot (needs permission / working / idle / stopped), a "N need permission"
line, a shared-folder warning and a close button (a busy or waiting session needs a second press). Folder-picker rows get
the most urgent badge. Opening a saved session that is already live switches to it. Idle-exit applies per session.
Cap: 4 live processes by default, 1 to 8 in Settings > Code (`CCX_MAX_LIVE` overrides); starting another stops the least recently active idle one and refuses to start
when every other process is busy or waiting. Tests: `background_session_keeps_its_permission_card`,
`live_sessions_switch_and_close`, `live_cap_stops_idle_sessions_only`. Memory table for 1/2/4 sessions
measured (P4, `01-findings.md`). Not done: screenshot review.
### M5: Accounts and auto-switch: **IN PROGRESS** (first slice built, awaiting owner review)
Built: `ccx-accounts` (parses `cswap list/status --json`, `Cswap` runner with timeout, `AutoRun` for `cswap auto --json`),
`tools/mock-cswap` (records every argv, keeps fake accounts in a temp file, exits 64 on any command the app should not run),
the Accounts page (bottom-left sidebar button) and a composer chip (`chat/accounts.rs`: per-account 5h/7d bars, plan, stale/cached marker with
`usageError`, Refresh, **Switch** with a confirmation that shows the exact command), auto-switch toggle (off at every
start and never remembered; own confirmation; a **Watch only** dry-run option; last event shown), restart of live
sessions after the active account changes (a working session finishes its turn first, a pending permission is never
auto-resolved, the next message resumes with `--resume`), and a **Continue** button after a failed turn (never resent
automatically). `--mock` also swaps in `mock-cswap`, so the whole flow runs without touching a real account.
Also: the auto-switch confirmation has steppers for check interval (15-600 s), 5h threshold (50-100%) and a strategy cycle button, passed to `cswap auto` (per run, never remembered; weekly threshold and cooldown are supported in `AutoOptions` but have no UI yet).
Settings > Accounts page done (interval, 5h and 7d thresholds, cooldown, strategy, reset; saved in `settings.json` `auto`, validated against cswap's ranges; the confirmation box shows the active options). A live manual switch was checked with the owner's OK (see findings).
Usage-limit modal (owner request, 2026-12-05, `chat/limit.rs`): a turn refused by a plan limit opens a modal (which limit, reset time and countdown, 5h/weekly bars, Switch account when cswap has more than one, Not now), and it **always offers auto-continue at the reset**. This refines the "never resend automatically" rule: nothing is sent unless the user picks auto-continue for that hit; ccx then sends "Continue" 30 s after the reset (or retries every 15 min when no reset time is known), at most 4 tries, per session, never remembered. A banner above the composer shows the countdown with Continue now / Cancel. Also new: tool-result images as thumbnails with a lightbox (`chat/images.rs`) and the `AskUserQuestion` modal (`chat/ask.rs`). Mock scenarios: `image`, `ask`, `limit`.
Not done: switch-event name for a real auto switch
(unverified, see `01-findings.md` M5 notes), per-session accounts via `cswap run` (experimental, see findings).
Original spec:
- `ccx-accounts` wraps `cswap list/status --json` (poll rarely; honour cache age; handle 429/stale). Side panel: active account,
  per-account 5h / 7d usage, manual switch (confirmation dialog, then `cswap switch <n>`).
- Auto-switch toggle: **off by default**, with a visible note that rotating accounts around limits may put the accounts at
  risk under Anthropic's terms. Run `cswap auto --json` as a child and parse its events. Don't reimplement its logic.
  Show the last switch.
- After a switch: let the current turn finish, then restart the process with `--resume <session-id>`. If a turn failed on
  a limit, offer a **Continue** button and never resend automatically.
- Everything is tested against `mock-cswap` (records calls, so tests can assert that no real account is touched).
  Live checks stay read-only or `--dry-run`. Ask the owner before any real switch, and say exactly what will run.
- Verify with the owner's permission only: whether a live `claude` picks up swapped credentials.

### M6: Performance pass, comparison report, installer: **MOSTLY DONE** (baseline and idle-CPU fix measured 2026-12-06 with `tools/measure.ps1`; installer built; official-app comparison measured 2026-12-06; idle CPU, session switch and fps still open, see `01-findings.md`)
- Measure the official Claude desktop app on the same scenarios where possible: cold start, 2,000-message session open,
  scroll, streaming, idle memory (private working set per process and total), idle CPU. Present a table next to ccx.
- Optimise against the data, in the order measured. Don't optimise blind.
- Report total idle memory including child processes with the idle-exit policy on.
- Installer: personal use, so something simple (a per-user installer or a portable zip plus Start menu shortcut).
  No auto-update or distribution features.
- Accept: every target in section 5 is either met or has a documented miss with numbers and a proposal.

### M7: Start new sessions from a Remote Control session: **BUILT, awaiting a phone test** (owner request, 2026-12-05; probe and notes in `01-findings.md`)
Goal: from a phone/claude.ai RC session, ask for a fresh session (empty context) in the same folder, without spending
tokens in the parent. **No MCP tool** (its schema and each call would cost tokens every turn); use a local hook instead.
- **Mechanism:** a `UserPromptSubmit` hook, `ccx.exe hook new-session`, added to the inline `--settings` JSON next to
  the existing `PreToolUse` Bash hook (`ccx-session` `inline_settings`, new `SessionConfig.prompt_hook`). It runs
  locally before the prompt reaches the model. Prompts without the reserved prefix (default `ccx new `, configurable)
  exit at once with no output. On a match the hook sends `{prompt, cwd, session_id, permission_mode}` to the running
  ccx over a per-user named pipe, waits for the new session's RC URL (`system/bridge_status`), and returns
  `{"decision":"block","reason":"Started new session: <url>"}`. A blocked prompt never reaches the model and is
  dropped from context, so the parent spends zero tokens.
- **Step 0, verify with a throwaway probe (record fixtures):** `UserPromptSubmit` fires for prompts that arrive via RC;
  the block `reason` reaches the RC client; the chosen prefix is not rejected by the CLI before the hook (a `/` command
  might be). If the reason is not shown remotely, have ccx push the URL as a notice instead. If the hook does not fire
  for RC prompts, stop and write the finding and alternatives before building anything else.
- **Behaviour:** the new session inherits the **parent's permission mode** (never wider), gets RC turned on
  (`set_remote_control(true)`), and is parked, not focused, so it does not steal the window at the desk. It goes through
  the process cap and idle-exit; at the cap the block reason says so and no other session is killed. The hook fails
  open (pipe missing or timeout: the prompt passes through unchanged). Settings toggle, **off by default**.
- **Not included:** carry-over summary (needs a model call; paste what you need into the prompt).
- **Build order:** probe and fixtures, `prompt_hook` in `SessionConfig` plus test, `hook new-session` subcommand,
  pipe server feeding the UI thread through the waker/queue, spawn path (`blank_live` + spawn + RC on), setting, tests.
- **Tests:** hook JSON and prefix matching, one-`--settings` merge, pipe round trip, permission-mode inheritance,
  cap path, fail-open; then a manual run against a real phone session.
- **Accept:** a phone RC session sends the prefixed message, a new RC session appears with the parent's permission mode
  and the URL comes back, and the parent's token ledger shows no new usage for that message.

## 7. Working agreements for any session

- Update this file's status markers and add a dated "M<N> notes" section to `01-findings.md` at the end of each milestone.
- Record real CLI output as fixtures (scrubbed) instead of describing it from memory.
- Keep milestone PRs or commits small, and keep a test command that passes from a clean checkout.
- End each milestone with a message that lists: what changed, how to run, test results, measured numbers vs targets,
  unverified items, and the question "proceed to M<N+1>?".
- If something in the brief can't be met via supported CLI behaviour, write the finding down and propose alternatives
  before building a workaround.
