# Milestone 1 — Environment, CLI protocol findings

Measured on this PC (Ryzen 5 5600X, RTX 3060 Ti, 16 GB, Windows 11 Home 10.0.26300), 2026-12-05.
"Verified" = observed from real output, recorded in `fixtures/`. "Unverified" = not yet tested.

## 1. Environment

| Item | Result |
|---|---|
| Rust | 1.98.0 stable, `x86_64-pc-windows-msvc` |
| MSVC | VS 18 BuildTools, MSVC 14.51 (links fine) |
| `claude` | 2.1.336, `C:\Users\Riley Peel\.local\bin\claude.exe` (a real `.exe`, not a `.cmd` shim) |
| `cswap` | 1.4.0, `C:\Users\Riley Peel\.local\bin\cswap.exe` (also a real `.exe`) |
| **Disk** | **C: has only ~3.9 GB free.** D: 313 GB, E: 65 GB. GPUI release build needs several GB, so build with `CARGO_TARGET_DIR=D:\ccx-target`. The cargo registry (1.3 GB) is on C:. |
| Windows SDK `fxc.exe` | Not found, but GPUI 0.2.2 builds and runs without it |
| Official app | Claude desktop is installed (Electron, `AnthropicClaude\app-18.35363.2`) and running |

Path hazard: `$env:TEMP` expands to the 8.3 short form (`C:\Users\RILEYP~1\...`). Claude Code then keys history by that
spelling, so the same folder appears as two project dirs (`C--Users-Riley-Peel-...` and `C--Users-RILEYP-1-...`).
The app must canonicalise paths (`dunce::canonicalize` / `GetLongPathNameW`) before using them as environment ids.

## 2. `claude` stream-json protocol (verified)

Working invocation:

```
claude -p --input-format stream-json --output-format stream-json --verbose --include-partial-messages
       [--model <alias>] [--permission-mode default|acceptEdits|plan|...] --permission-prompt-tool stdio
       [--resume <session-id>] [--session-id <uuid>]
```

- `--verbose` was used on every run. I did not test without it, so I'm keeping it.
- The process stays alive between turns while stdin is open. EOF on stdin ends it.
- On a Windows GUI parent, spawn with `CREATE_NO_WINDOW (0x08000000)`. Verified from Python, with no console flash.
- Input line: `{"type":"user","message":{"role":"user","content":[{"type":"text","text":"..."}]}}`.
- Output is NDJSON. Event types seen (`fixtures/claude/*.jsonl`):
  - `system/init`: `session_id`, `cwd`, `model`, `permissionMode`, tool list, slash commands. It is large, so parse it lazily.
  - `system/status` (`requesting`...), `system/commands_changed`, `system/task_summary`, `system/thinking_tokens`
  - `system/post_turn_summary`: a short status of the turn
  - `stream_event`: raw Anthropic SSE events wrapped as `{"event":{...}}`: `message_start`, `content_block_start`
    (`text` / `tool_use`), `content_block_delta` (`text_delta` / `input_json_delta`), `content_block_stop`,
    `message_delta`, `message_stop`. These are the per-token stream.
  - `assistant`: the complete message after each block or turn, including `tool_use` blocks.
  - `user`: `tool_result` blocks, with `is_error` and `tool_result_meta.permission_decision`.
  - `rate_limit_event`: `rate_limit_info.unifiedWindows.{five_hour,seven_day}.{utilization,resetsAt,status}`. This is
    a free source of usage and limit state, with no extra API call from us.
  - `result` (`success` or `error_during_execution`): `session_id`, `total_cost_usd`, `usage`, `is_error`.
- Streaming gives about 10 text deltas for a short reply. They must be batched per frame in the UI.

### Permissions (verified, both allow and deny)

`--permission-prompt-tool stdio` makes the CLI ask the host over the same pipes.

CLI → us:
```json
{"type":"control_request","request_id":"…","request":{"subtype":"can_use_tool","tool_name":"Write",
 "input":{"file_path":"…","content":"x"},"description":"out.txt",
 "permission_suggestions":[{"type":"setMode","mode":"acceptEdits","destination":"session"}],
 "decision_reason":"…","decision_reason_type":"safetyCheck","tool_use_id":"toolu_…"}}
```
us → CLI:
```json
{"type":"control_response","response":{"subtype":"success","request_id":"…",
 "response":{"behavior":"allow","updatedInput":{…original input…}}}}
{"type":"control_response","response":{"subtype":"success","request_id":"…",
 "response":{"behavior":"deny","message":"User denied"}}}
```
- Allow wrote the file. Deny did not; the model saw `tool_result is_error` with our message.
- `permission_suggestions` can drive "Always allow" buttons. Not yet exercised.
- Read-only Bash (`echo`) was auto-allowed and raised no prompt, so the prompt set is decided by the CLI's rules and mode.
- We never pass `--dangerously-skip-permissions`. The default mode is `default`.

### Other control requests

- `{"type":"control_request","request_id":"init1","request":{"subtype":"initialize"}}` returns a `control_response`
  with the `commands` list (slash commands/skills). Useful for a slash-command picker.
- `interrupt` works: `{"request":{"subtype":"interrupt"}}` ended the turn with `result/error_during_execution`
  (`fixtures/claude/interrupt.jsonl`) and the process stayed usable.
- Unverified (M2/M3): `set_model`, `set_permission_mode`, `--resume` round trip, image content blocks,
  `--replay-user-messages`.

### Session history

- Stored at `~/.claude/projects/<cwd with : \ / . replaced by ->/<session-id>.jsonl`. Read-only for us.
  `CLAUDE_CONFIG_DIR` is unset here, so the default is used.
- A `--no-session-persistence` run writes nothing; the other probes each created a `.jsonl`.
- Renaming must go through the CLI (`--name`, or a supported command). We will not edit these files. The mechanism is
  still to be confirmed in M4.

## 3. `cswap` findings (verified, read-only plus dry-run)

- `cswap list --json` and `cswap status --json` (`schemaVersion: 1`) give, per account: `number`, `email`, `active`,
  `usage.{fiveHour,sevenDay}.{pct,resetsAt,countdown}`, `plan.label`, `usageAgeSeconds`, `loginExpiresAt`.
  They never include tokens.
  Fixtures: `fixtures/cswap/{list,status}.json` (emails scrubbed).
- `cswap list --token-status` prints token diagnostics. The app will never call it.
- `cswap switch <num|email>` switches (not run). `switch --json` exists.
- `cswap auto --once --dry-run --json` is the safe live check. It emitted JSON events (`poll`, `no-switch`) and
  exited with code 2 (`reason: active-usage-stale`).
  Fixture: `fixtures/cswap/auto_once_dry_run.jsonl`.
  Exit code means the outcome, so the full code table is still to be recorded from the README.
- Real-world caveat: usage fetches can fail with `http-429`, and cswap then reports stale usage.
  The GUI must show `usageAgeSeconds` and poll rarely. `cswap list` already caches.
- `cswap auto` has `--interval`, `--threshold`, `--cooldown`, `--strategy` and `--json` events, so we can run it as a
  child and parse its event stream rather than reimplement it. The current config is `autoswitch.threshold = 98`.
- **I did not run anything that switches, adds, removes or purges accounts.**
- Auto-switch while a `claude` process is running: cswap swaps credentials on disk. A running `claude` may keep the old
  token until restart. That is why the plan restarts the process with `--resume` after a switch. This still needs a
  live test with the mock (M5).

## 4. GPUI feasibility prototype (`proto/`)

2,000 markdown messages (heading, paragraph, bold and inline code, list, code block), virtualized with GPUI's
`list` element (variable height, `ListAlignment::Bottom`, 800 px overdraw), plus a live streaming message appended
and re-parsed every 16 ms tick from a 500 Hz producer. Release build, Windows 11.

| Metric | Result | Target |
|---|---|---|
| Parse and build 2,000 messages | 12–27 ms | — |
| Window ready (warm exe) | **~0.66 s** (two runs); first run of a fresh exe was 2.4 s (AV scan) | < 1 s |
| Private working set, streaming at 35 fps | **32–37 MB** | < 150 MB |
| CPU while streaming | 1–4 % of total CPU | — |
| `render()` rate | 34–38/s | 60 fps |

Notes:
- The 35/s render rate is **my prototype's timer**, not GPUI. The 16 ms `Timer` on Windows has about 15.6 ms
  granularity, so it fires about every 31 ms. M2 will drive batching from the frame callback (`window.on_next_frame` /
  `request_animation_frame`) instead, and re-measure.
- This prototype has no syntax highlighting, images or tool cards. Highlighting will add memory (syntect grammars are
  several MB). It is the main risk to the 150 MB target and is measured in M2.
- Scroll smoothness was not measured; that needs an interactive run, which is planned for M2.
- **Verdict: GPUI is viable. No need to compare Slint or Iced yet.** I will revisit it if M2 shows a real problem.
- `gpui` 0.2.2 from crates.io builds with stable Rust 1.98 on this PC. A clean release build takes ~3m20s.

## 5. Official Claude desktop app, for comparison (rough)

16 `claude.exe` processes: Electron pieces plus 5 spawned Claude Code CLI children
(`AppData\Roaming\Claude\claude-code\2.1.335\…`).
- Sum of private working set across all 16: **~1.7 GB**, with a Claude session open and busy.
- 5 CLI children at 210–270 MB working set each (~1.2 GB). This supports the plan to exit idle `claude` processes.
- This is **not** a like-for-like benchmark. The proper side-by-side, with an identical 2,000-message session, cold start
  and scroll tests, is scheduled for M6.

## 6. Feature feasibility

| Feature | Supported by CLI? |
|---|---|
| Chat, streaming, interrupt | Yes (verified) |
| Real allow/deny prompts | Yes (verified) |
| Model and permission-mode pickers | `--model` / `--permission-mode` at spawn. Live change probably via control requests (to verify) |
| Environments (project folders) | Yes: one `cwd` per process |
| Session list, resume, search | Reading `~/.claude/projects/**/*.jsonl` (read-only) plus `--resume` |
| Session rename | To be confirmed (M4). Fallback: keep names in our own side file, never edit CLI files |
| Per-account usage | Yes, via `cswap list --json` and the `rate_limit_event` stream |
| Manual switch / auto-switch | Yes, via `cswap`; auto is untested live by design |
| Idle process exit and respawn | Yes: `--resume <id>` (round trip still to verify in M2) |

## M2 notes (2026-12-05)

Release build, same PC. Memory = private working set (`Get-Counter '\Process(ccx)\Working Set - Private'`).

| Metric | Result | Target |
|---|---|---|
| Cold start to first frame (warm exe, 8 runs) | 0.62 to 1.35 s, median ~0.8 s; first run of a fresh exe 2.6 to 4.6 s (AV scan) | < 1 s: borderline |
| Private working set, 2,000 rows, highlighting on, idle | 22 to 24 MB | < 150 MB |
| Private working set, streaming into that session | 26 MB | < 150 MB |
| Renders while streaming (2,000 rows, 4,000 deltas) | steady ~240/s | 60 fps |
| Idle CPU (2,000 rows, no stats flags) | ~0.8% of one core | ~0 %: near, not zero |
| Loading 2,000 rows into the transcript | ~11 to 13 ms | n/a |
| Session switch < 100 ms | not measured (M4: no session switching yet) | < 100 ms |
| `claude` child RAM | not reduced yet (idle-exit is M4/M6) | report |

- **Highlighter choice (measured):** 308 KB of mixed Rust/Python/JS/JSON/bash. tree-sitter: 1.5 MB, 0.17 s. syntect
  (default-fancy): 46 MB, 1.39 s. tree-sitter chosen.
- **Per-message list rows missed 60 fps** for long replies (22 KB: ~27 renders/s late in the stream); fixed by one row
  per markdown block (see architecture notes).
- **`--resume` verified** with a real haiku run: same `session_id`, earlier context remembered
  (`fixtures/claude/resume.jsonl`), and via `ccx-session`'s opt-in real test across a process restart.
- Killing `ccx.exe` with `Stop-Process -Force` while a session runs leaves no `mock-claude` (Job Object).
- Not measured: scroll smoothness by hand (needs an interactive run), 120+ Hz display effects on the render counter,
  first-frame cost breakdown (the ~0.8 s is mostly GPUI/window creation, as in the M1 prototype).
- Image content blocks verified (see M3 notes). Unverified still: `--replay-user-messages`.
- Known gaps: Windows console flash was checked only by the flag test and by eye (no flash seen).

### M2 gap fixes (2026-12-05)

- **`set_model` and `set_permission_mode` verified** (`fixtures/claude/set_options.jsonl`): requests
  `{"subtype":"set_model","model":"sonnet"}` and `{"subtype":"set_permission_mode","mode":"acceptEdits"}` return
  `success` (`{model:"claude-sonnet-5-5"}` / `{mode:"acceptEdits"}`) and the next turn's `init` and `modelUsage` use the new
  values. The pickers now change a live process with no restart (only "default model", which has no alias to send, respawns).
- **Links are clickable** (http, https, mailto only; other schemes are ignored).
- **Composer undo/redo** (Ctrl+Z, Ctrl+Y or Ctrl+Shift+Z; typing coalesces into word-sized steps, 200-step cap).
- **Sub-agent (Task) output is shown**, indented with a left rule: complete messages, tool rows and results. Its stream
  deltas are skipped on purpose (block indexes would collide with the main message; the full message has the content).

## Conversation rewind (verified, M3)

`claude -p --resume <id> --resume-session-at <assistant-uuid> --fork-session` continues from that message in a new
session. Verified with real haiku runs: two turns (PINEAPPLE, then MANGO), resumed at turn 1's assistant uuid, asked for
the secret words: the model answered only PINEAPPLE, the fork got a new session id, and the original history file still
contained MANGO (unchanged). Without `--fork-session` the same session id is reused (not used by ccx). The flag is
not listed in `--help`, so re-check it after CLI upgrades. The uuid to use is the top-level `uuid` of the stream-json
`assistant` line; it equals the `uuid` in the history jsonl (checked). ccx continues from the last assistant uuid of the
latest earlier turn; rewinding to before the first message starts a brand-new session.

## M3 notes (2026-12-05)

- Done: permission cards, tool cards (Bash/Read/Grep/Glob/Task/Edit/Write/MultiEdit with diffs), image and file attach,
  clipboard image paste, ccx-owned file checkpoints with Undo and rewind (files, conversation, both), edit-and-resend.
- Images are downscaled to a 1568 px longest edge before sending (PNG stays PNG, otherwise JPEG q85); the 5 MB cap is
  checked after scaling. Unit-tested in `attach.rs`.
- Not done: the M2.5 UI pass (sidebar, themes, settings, slash/@ menus). M4's picker and session list start as plain
  components and get restyled when that pass happens.


## M5 notes (2026-12-05)

Verified (read-only or help output only; nothing that switches, adds, removes or purges was run):
- `cswap auto --help`: `--once` exit codes are **0 switched, 1 error, 2 no action needed, 3 blocked (no viable target or all
  exhausted)**. Flags: `--interval` (min 15, default 60), `--threshold`, `--weekly-threshold`, `--cooldown`, `--model`,
  `--strategy {best,weekly-first,consume-first,priority-consume-first}`, `--dry-run` ("never switch or write state"), `--debug`.
- `cswap switch <num|email>` switches; bare `cswap switch` rotates to the next account. ccx only ever passes a number.
- Other commands worth knowing: `disable/enable <n>` (hold an account out of auto-rotation), `threshold`, `priority`,
  `alias`, `map <n> [path]` + `run` (see below). None are wired yet.
- **`cswap run [NUM|EMAIL]` is EXPERIMENTAL**: "launch Claude Code as a stored account in this terminal only (the default
  login and other terminals are unaffected)". It would give per-session accounts without a global switch, but it launches an
  interactive Claude Code and its help shows no way to pass `claude` arguments, so it is not usable for our stream-json child.
  Revisit after M5 review: possibly `cswap run` sets a profile dir we could pass to `claude` through an env var.
- Unverified: the event name `cswap auto --json` emits for a real switch (only `poll` and `no-switch` are recorded). The
  app therefore detects a switch from the account list (active number changed) and from `poll` events, and treats any other
  event as "noteworthy, re-list". `mock-cswap` emits `switched` as its own guess; no code depends on that name.
- Whether a running `claude` notices swapped credentials is moot: the app restarts sessions after a change instead.
- **Verified (owner, 2026-12-06):** switching accounts during a running session works cleanly in the ccx app. The notice
  "The account changed. This session restarts on your next message and keeps its history." appears, and the next message
  resumes on the new account. (The "Session process exited with code 1" line shown at the restart is the old process ending.)

Live switch check (2026-12-05, owner-approved; ran `cswap auto --once --json --dry-run`, `cswap switch 2`, `cswap switch 1`):
- `cswap switch 2` takes effect for a **new** `claude` process at once: `claude auth status` changed email and org before/after.
  Restored to account 1 afterwards. So ccx's restart-after-switch rule is correct for fresh processes.
- Whether an already-running `claude` re-reads credentials: no longer needed (see the verified restart flow above).
- Still unverified: the real auto-switch event name. A real `cswap auto --once` did not switch (active usage reading was stale, 429), and ccx
  must not force one. `--dry-run` printed `poll` with `threshold`, `headroomPct`, `windowsPct`, `fetchErrors`, then `no-switch`.
- cswap ranges (from `--help`): threshold 40-99.9, weekly 50-99.9, interval min 15, cooldown default 300. Settings > Accounts clamps to these.

Worktree sessions (`claude --worktree`, verified with a throwaway repo and haiku):
- `-p --worktree` creates `<repo>\.claude\worktrees\<random-name>` on a branch `worktree-<name>` and the `init` event's
  `cwd` is that folder. The repo has to have a commit. The main repo then shows `.claude/` as untracked (not ignored for you).
- `--resume <id>` finds the session from the main repo folder and from the worktree folder, and the resumed `init.cwd` is the
  worktree, so ccx keeps using the environment folder as its cwd. `--worktree` is only passed for a fresh session.
- Not handled yet (X2c): cleanup (Keep / Merge / Delete) and grouping worktree sessions under their repo in the sidebar.

Logging:
- `ccx-log`: file `%APPDATA%\ccx\logs\ccx.log` (rotates to `ccx.log.1` at 2 MB). `CCX_LOG=debug` or `--log debug`,
  per target `CCX_LOG=info,ccx_session=trace`, `CCX_LOG_STDERR=1` to also print, `CCX_LOG_DIR` to move the folder.
  Logged: startup (args, cwd, claude path), every spawn (pid, cwd, resume id, worktree, model, mode; full argv at debug),
  process exit codes, stderr (debug), bad stdout lines, turn results with cost and duration, permission requests and
  decisions (tool name only, never inputs), interrupts, submits (length only, not text), cswap calls (account numbers only,
  never emails), account changes, and panics with a backtrace. `trace` also logs the first 200 chars of each line sent to
  `claude`, which includes prompt text, so use it only when debugging.

## Auto mode, plan usage and token-saving audit (2026-12-05, CLI 2.1.336)

- **`--permission-mode` choices are now** `acceptEdits, auto, bypassPermissions, manual, dontAsk, plan` (from the CLI's own
  validation error). `default` is no longer listed but is still accepted, so existing spawns are unaffected.
- **Auto mode verified** (`fixtures/claude/set_auto.jsonl`): `set_permission_mode` with `mode:"auto"` returns success
  (`response.mode = "auto"`) and the next turn's `init` reports `permissionMode:"auto"`. Auto is classifier-checked, not a
  bypass: risky actions still arrive as `can_use_tool`. It is in the picker and the Shift+Tab cycle; `bypassPermissions`
  stays excluded.
- **`rate_limit_event` carries every window** in `rate_limit_info.unifiedWindows` (`five_hour`, `seven_day`, each with
  `utilization` 0-1, `resetsAt`, `status`). The top-level `rateLimitType` is only the window nearest a warning (in every
  fixture it is `seven_day`), so reading only the top level lost the 5-hour figure. Parsed into `RateLimit.windows`.
- **Prompt cache TTL is 1 hour**: `usage.cache_creation` reports `ephemeral_1h_input_tokens` (5m is 0).
- **Resume within the TTL reads the warm cache** (measured, haiku): turn 2 in one process read 22,919 / wrote 10,073;
  after killing the process and `--resume` in a new one, the next turn read 31,120 / wrote 2,312. So idle-exit (default
  10 min) costs no extra tokens when the user returns within the hour; after an hour the cache is cold either way.
- **Image limits**: current models (Opus 4.7+, Sonnet 5+) read images at full detail up to 2576 px on the long edge and
  3.75 MP (older models: 1568 px). ccx used to downscale to 1568 px, which threw away detail current models would use.

## 2026-12-05 notes (CLI 2.1.336, verified with a tiny haiku run)

- **Thinking text is omitted by default.** Thinking blocks arrive with an empty `thinking` string (only a signature),
  so the transcript showed "Thought · 0 words". The hidden flag `--thinking-display summarized` (choices `summarized`,
  `omitted`, `highlights`; also the `showThinkingSummaries` setting) makes the stream carry summary text. ccx passes it
  by default (Settings > Thinking summaries).
- **Context window comes from `result.modelUsage.<model>.contextWindow`.** It reported 1,000,000 for haiku and the
  owner's models, so the old hard-coded 200K made 293K look "over the limit" when it was 29 %. ccx now uses that value
  (falls back to the last one seen, then the model-id guess). `--autocompact <auto|tokens>` exists for setting the
  auto-compact window if that is ever wanted.
- **`--append-system-prompt` works in stream-json mode** (the reply followed an appended instruction). Used for the
  efficiency guidance (`efficiency.rs`).

## Images, questions, usage limits (2026-12-05, CLI 2.1.336)

- **Tool-result images**: `tool_result.content` may hold `{"type":"image","source":{"type":"base64","media_type":...,"data":...}}`
  blocks (Read on an image). Parsed into `ToolResult.images` (max 4 per result, 12 MB decoded each); the text still says `[image]`.
- **`AskUserQuestion`** arrives as an ordinary `can_use_tool` request with `input.questions[]` (`question`, `header`,
  `options[{label, description}]`, `multiSelect`). Answer = allow with `updatedInput` = the input plus
  `answers: {<question text>: <label>}` (checked in the CLI bundle: the TUI does exactly this). Multi-select labels are
  joined with ", "; free text is sent as the label. Not yet recorded from a real run: record a fixture when convenient.
- **Usage-limit failure**: the bundle composes "You've hit your <limit> · resets <time>" (older builds: "Claude AI usage
  limit reached|<epoch>") and the stream's `rate_limit_event` window has `status: "rejected"` with `resetsAt`.
  `transcript::limit_failure` accepts either signal. **Not recorded from a real limit hit** (the `limit` mock scenario
  is synthetic); record one, scrubbed, the next time a real limit is hit.

## M6 notes (2026-12-05)

First slice: `tools/measure.ps1` (release build, `--mock`, no tokens, no real account). Built into a separate target dir
because the running ccx locks `release\ccx.exe`. Same PC as the M2 numbers; ccx at commit f2797fb plus the script.

| Metric | M2 | Now | Target |
|---|---|---|---|
| Cold start to first frame (8 runs, warm exe) | median ~0.8 s | median 0.74 s (0.54 to 0.85) | < 1 s: met |
| Private working set, 2,000 rows, idle | 22 to 24 MB | 32.1 MB | < 150 MB: met |
| Idle CPU, 2,000 rows, 15 s | ~0.8% of one core | 1.46% of one core | ~0 %: **miss, and up from M2** |
| Child processes at idle | n/a | 1 | report |

Open:
- **Idle CPU doubled since M2.** Not yet bisected. Suspects: the per-frame/timer work added since (0.7 s file watcher,
  3 s `refresh_cli_names`, Discord and update threads, animation timers). Next step: sample with `--stats` and toggle
  each timer off to find the source.
- Not measured yet: session switch with 2,000 messages, scroll and streaming fps, total idle memory with a real `claude`
  child under the idle-exit policy.
- **Official Claude desktop app comparison not started.** It needs the app launched on this PC (it is installed under
  `%LOCALAPPDATA%\AnthropicClaude`); waiting for the owner's OK to launch it.
- Installer not started.

### M6 idle CPU bisect (2026-12-06)

`--stats` at idle showed 2 to 2.5 full-window draws per second with nothing happening: the composer's caret blink
(530 ms phase) called `cx.notify()` even when the window was minimised or unfocused, and a draw with 2,000 rows costs
about 8 ms. Fix: the blink task skips the notify while `ui::window_active()` is false. Idle CPU (2,000 rows, minimised,
15 s): 1.88% (same machine, same day, before) to 1.04% of one core. Cold start 0.53 to 0.56 s, private working set 32 MB.

Still open: with the window **focused** the blink still redraws the whole window twice a second (about 1.5 to 2%).
Proposal: cache the transcript view (`AnyView::cached`) or paint the caret as its own layer so a blink does not redraw
the list. Also still open: the official-app comparison (needs the owner's OK to launch it), session-switch, scroll and
streaming fps, and total memory with real `claude` children. Installer is done (`tools/install.ps1`, `tools/release.ps1`).

### M4b P4: several live sessions (2026-12-05)

`tools/measure.ps1` section 3, release build, `--mock` (so the child `claude` is the tiny mock: ccx's own cost per
session, not the real CLI's). `CCX_BENCH_SESSIONS=N` with `--auto-prompt` starts N sessions. 2,000 rows loaded.

| Live sessions | ccx private working set | child processes (incl. mock-cswap) |
|---|---|---|
| 1 | 37.8 MB | 2 |
| 2 | 37.5 MB | 3 |
| 4 | 39.4 MB | 5 |

ccx itself costs about 0.5 MB per extra session, so the app budget (< 150 MB) is not what limits the cap of 4. The real
limit is the `claude` processes (each is a Node-sized process, hundreds of MB in a busy session), which this mock run
does not show; the cap of 4 and idle-exit stay the guard. Not measured: session-switch time (the switch is a field swap,
no I/O, but unmeasured) and total memory with real `claude` children. The idle CPU of this run (5%) was taken while
another build was running and must not be compared with the 1.46% above; repeat on a quiet machine.

## M7 notes (2026-12-05)

Step 0 probe (real CLI 2.1.336, `-p` stream-json, inline `--settings` hook, no phone yet), fixture
`fixtures/claude/hook_prompt_block.jsonl`:
- A `UserPromptSubmit` hook receives `{session_id, cwd, permission_mode, prompt, prompt_id, transcript_path, ...}` on stdin
  and runs through Git Bash (so `'C:/path/ccx.exe' hook new-session` quoting works; `cmd /c` did not and the prompt went
  to the model, which cost a few tokens).
- Answering `{"decision":"block","reason":"..."}` stops the prompt: no model call (`num_turns` 0, zero usage) and the
  CLI emits `system/informational` with `prompt_submit_outcome {kind: blocked_by_hook, prompt_kept: false, reason}`.
- `session_id` in the hook input equals the `system/init` session id, which is how ccx finds the parent session.
- **Still unverified (needs a real phone/claude.ai RC session):** that the hook fires for prompts typed in an RC client and
  that the `reason` text is shown there. If the reason is not shown remotely, the fallback in the plan stands (push the
  URL as a notice). Test: turn the setting on, start a session with Remote Control, send `ccx new hello` from the phone.
- Built: `SessionConfig.prompt_hook`, `ccx hook new-session`, loopback socket server (`new_session.rs`; port and a random
  token in `%APPDATA%\ccx\newsession.json`), `chat/rc_spawn.rs` (parent's mode, Remote Control on, parked, cap refuses
  without stopping anything), Settings > Window switch (off by default; prefix via `rc_prefix` in `settings.json`).
  mock-claude now answers `remote_control` with a fake link.

## Output quality measurement and verdicts (2026-12-06, CLI 2.1.337)

Scanner: `ccx quality-report [dir]` (`ccx-history/src/quality.rs`, defaults to `~/.claude/projects`; about 1 minute on a
debug build). Over **1,679 recorded sessions, 98,201 tool calls**:

| Event | Count | Per 1,000 calls | Est. tokens | Note |
|---|---|---|---|---|
| `wasted_read` (identical output, in context, unedited) | 128 | 1.30 | 111K | Agrees with the read-dedup replay (102 refusable, ~115K tokens) |
| `edit_miss` ("String to replace not found") | 204 | 2.08 | 54K | 138 of 204 recovered; median 1 call to a successful Edit of the file; 19 needed a Read first |
| `edit_stale`, `edit_unread` | 43, 53 | 0.44, 0.54 | 33K, 31K | The CLI already blocks these itself |
| `repeat_fail` | 11 | 0.11 | 5.6K | Too rare to justify a hook |
| `unverified_claim` (approximate) | 164 | 1.67 | n/a | Words, not tool results |
| `user_correction` (approximate), `post_compact_violation` | 19, 0 | 0.19, 0 | n/a | Too few to justify pins |

Everything the plan listed is small: the largest avoidable cost is about 0.1 % of the sessions' tokens. Quality events are
rare, so none of them is a headline; the measure is useful mostly as a regression guard and for judging claims.

**Measurement pitfall (fixed):** transcripts contain `api-request-blob` / `api-request-shape` / `attachment` lines that
replay earlier tool calls and results. A scanner that reads every line double-counts: the first run reported 5,513
"wasted reads" and 119K calls. Only `user` / `assistant` / `system` lines are conversation.

**S1 result (verdict on Q1.2 and Q4.1 as hooks): impossible on this CLI.** With real haiku runs and probe hooks on
`PreToolUse`, `PostToolUse` and `PostToolUseFailure` (no matcher), an `Edit` whose `old_string` is not in the file fires
**none** of them: the tool validates its input first and returns "String to replace not found" before any hook runs
(a `Read` in the same setup fired `PreToolUse`). The same holds for the ambiguous-match and stale-file errors. So a
hook cannot add the closest region of the file, and the edit-guard that was built and unit-tested was removed. Its offline
replay, for the record: of 222 recorded misses 37 could be rebuilt from a whole-file Read, the guard would have spoken on 34
and its excerpt held the text of the later successful edit for 12 (35 %). With a recorded median recovery of one call
there was little to gain anyway.
Left to the model's own message, a prompt hint (Q5.2) does not pay either: about 25 tokens per turn against 0.55 tokens
per call of measured miss cost.

**Built:** the scanner and `quality-report` (Q0.1, Q0.2) with a hook audit section: for each blocking hook found by its
marker (`[ccx read-dedup]`) it counts fires, whether the model changed course, retried unchanged, dropped the read, and
whether the follow-up succeeded. First live reading: 5 blocks, 0 changed course, 2 retried unchanged, 3 moved on without
re-reading, 2 follow-ups succeeded. Far too few for a verdict ("not enough data" per the plan's 200-event rule).
`cargo build|check|clippy|test` output now starts with an exact `ccx: ...` summary line (Q2.1): counts of errors and
warnings with the first error's location, and `N passed, M failed (names)`. It appears only when there is an error, a
failed test, or warnings in output over 40 lines; a green run gets no extra line. Checked against independent counts
from the raw fixtures (1 error, 1 warning, first at `src\lib.rs:1:43`; 2 passed, 1 failed).

**Not built, with reasons:** Q1.1/Q1.2/Q1.3 (no hook point, above), Q1.4 post-edit syntax check (`PostToolUse` does fire
for successful edits, but no measured event it would remove: fix-up edits after a bad edit were not counted, so it stays
unbuilt until that is measured), Q4.1 (0.11 per 1,000 calls), Q3 pins (0 post-compaction corrections in 33 compactions),
Q2.4 (wasted reads are 1.3 per 1,000 calls), Q5.x (see above).

## V-series and M6 measurements (2026-12-06, CLI 2.1.337)

Scripts: `ccx speed-report` (V0), `tools/spike_claude.py` (S-V1, S-V2, V2.3; real `claude`, haiku, a few hundred tokens), `tools/measure.ps1` (M6). Raw report: `docs/speed-report-2026-12-06.txt`.

### V0.2 where the time goes (1,701 recorded sessions, 4,202 prompts, 650 h wall time, away gaps over 30 min excluded)

| Bucket | Time | Share |
|---|---|---|
| Model (first block + generation) | 339 h | 52% |
| Tools (incl. permission waits) | 175 h | 27% |
| Human wait between turns | 137 h | 21% |

The scan takes 7 s (release build; acceptance was under 60 s). **The plan's prior is not confirmed: human wait is the smallest bucket, generation is the largest.** About 14 h of the tool bucket is `AskUserQuestion` (310 calls, median 1.3 min) and `ExitPlanMode` (47 calls), which are also human waits, so human time is about 151 h (23%) and real tool time about 161 h (25%). Bash is 136 h of the tool time: `python` 34 h (p95 1.8 min), `gradlew` 9 h, `dotnet test` 5.8 h, `cargo test` 3.6 h (p95 2.9 min). 4,517 adjacent single read-only calls could have been one turn; 13,200 of 77,694 tool turns were already parallel. Not recoverable from transcripts: permission wait (no request record), time to first token (the model bucket includes it). Both need a live recorder (V0.3).

### Spikes

- **S-V1 (detach a running Bash call): yes.** Control request `{"subtype":"background_tasks","tool_use_id":"..."}` (omit the id for Ctrl+B on everything) answers `{"backgrounded":true}`; the Bash call then returns a normal `tool_result` ("Command was manually backgrounded by user with ID ... output is written to <path>") within 0.2 s and the turn ended 2.4 s later. The tool result contract is intact, so V4.2 is feasible with no workaround. Tested with `tail -f` on a file in the session folder.
- **S-V2 (Enter to first token), 3 runs each, haiku, empty temp folder:** cold process (spawn then send at once) median 2.94 s; pre-warmed (initialized and idle) median 1.48 s. **Saving 1.46 s, far above the 300 ms bar, so V3.1 stays.** Spawn to `initialize` reply is 1.7 s. The temp folder has no project MCP servers or memory files, so a real project's saving is larger, not smaller.
- **S-V3 (toast action buttons): not measured.** Needs a registered AUMID and a Start menu shortcut (see `07`); no code path to test yet.
- **S-V4 (terse prompt replay on 20 prompts): partly run, output length only.** `python tools/spike_claude.py terse 2` (haiku, no tools, 4 post-edit style prompts x 2 runs, with and without `efficiency::TERSE`): mean output 787 -> 609 tokens (-23%), median 862 -> 649. Small and noisy (n=8 per arm, one terse run 882), but the direction supports V2.1 since generation is 52% of time. **Gate run on real prompts (`python tools/s_v4_gate.py 2`, haiku, read-only tools in this repo, 10 real prompts from this project's transcripts, not 20: only 12 self-contained read-only questions exist, 2 dropped):** terse did not cut output on tool-using answers (mean 2560 off vs 2778 terse tokens, median 2196 vs 1762; 14 and 15 of 20 runs finished, the rest hit errors/turn cap), and a blind sonnet pairwise judge split 6 terse / 7 off / 0 tie over 13 pairs. So: no measurable saving on analysis-style turns and no quality signal either way. `user_correction` cannot be replayed (it needs the user's next message), so the judge stands in for it. **Gate not passed: V2.1 stays opt-in.** The earlier -23% holds only for short post-edit replies without tools; a fair test needs edit turns, which means a sandbox copy of the repo.

### V2.3 fast mode

The chip is built (toggle through `apply_flag_settings {fastMode}`, no restart, applies from the next request). Measured output speed is about 90 to 250 tokens/s depending on model and effort (haiku ~250, opus low effort ~95). **The fast speedup itself could not be measured: this account answers `fast_mode_state: off`, `fast_mode_disabled_reason: extra_usage_disabled` for every run with `fastMode: true`.** The chip shows "Fast unavailable · extra usage disabled" in that case instead of claiming a gain. Measure the gain after enabling extra usage (one `python tools/spike_claude.py fast 3` with `SPIKE_MODEL=claude-opus-5-5`).

### V4.3 shell start cost (this PC, 10 runs)

Git Bash `-c true` 35 to 42 ms. PowerShell 5.1 `-NoProfile` 150 to 175 ms (the floor for powershell.exe). **PowerShell with the user profile 500 to 620 ms (first run 1.1 s), and the profile errors on every start (`fnm` not found at line 1 of `Documents\WindowsPowerShell\Microsoft.PowerShell_profile.ps1`).** If the CLI's PowerShell tool loads the profile, that is about 0.4 s per call plus noise in output; fix is to remove or guard the `fnm` line. The Bash tool is unaffected (35 ms).

### M6 (release build, same PC, mock claude)

| Metric | ccx | Official app (18.35363.2) | Target |
|---|---|---|---|
| Cold start to first frame / window | median 0.76 s (0.65 to 0.86), 8 runs | 2.45 s to main window (1 run) | < 1 s: met |
| Private working set, idle | 32.7 to 33.8 MB, 2,000 rows, 1 process | 762 MB, 10 processes (1,076 MB / 18 processes 12 s after launch) | < 150 MB: met |
| Idle CPU, settled | minimized 1.48%, visible 2.03% of one core (20 s, system CPU 10 to 19%) | 1.41% of one core (75 s after launch, system CPU 4%); 68% in the first 40 s | ~0%: **miss** (about the official app's level) |

- ccx idle CPU on a loaded machine (system 27 to 100%) read 1.0 to 2.6%; only the quiet-machine pair above is comparable. The `--stats` counter shows 0 to 2 draws/s while CPU stays above 1%, so what is left is not window redraws; per-thread sampling puts it on one thread (main). Proposal unchanged: cache the transcript view so the caret blink does not redraw the list, then re-sample with a per-thread profile.
- Live sessions (mock `claude`, ccx's own cost): 1 session 39.7 MB, 2 sessions 36.7 MB, 4 sessions 43.4 MB.
- Real `claude` children, observed on the running ccx: 154 to 200 MB private each (a debug-build ccx parent at 338 MB). Four live sessions are about 0.7 GB plus ccx, against 0.76 GB for the official app with no session running. The cap of 4 plus idle-exit stays the guard.
- **Not measured:** session switch time with 2,000 messages, scroll and streaming fps (needs interactive input; the mock stream is too short, 48 draws/s during a one-second burst). The official-app numbers are one launch; the app was closed afterwards and nothing of it was left running.

### Spike: per-session accounts via `CLAUDE_CONFIG_DIR` (X8.4)

Checked with `claude` 2.1.337 and an **empty temp dir**; no real credential file was opened.

- `CLAUDE_CONFIG_DIR=<empty dir> claude auth status` reports `loggedIn: false` and points `projectsDirectory` and `configDirectory` into that dir; the CLI creates `.claude.json` and `backups/` there. So credentials, `.claude.json` and history are all per config dir: a second dir is an independent login that never touches `~/.claude` or cswap's swap.
- `SessionConfig.env` already exists, so ccx could set the variable on one spawned process without reading anything.
- **Costs found in the code:** ccx reads `~/.claude` directly for settings, skills, CLAUDE.md, history (`cli_defaults.rs`, `filter_cmd.rs`, `tips.rs`, `config_ui/ext.rs`, `ccx-config`), so a session on another dir would not see or show those unless they are shared into it. `--resume <id>` looks in the dir's own `projects/`, so moving a conversation between accounts needs the transcript shared (a junction on `projects/`) or copied (which touches CLI history: hard rule 3 spirit).
- cswap does not manage such a dir, so its usage figures would come only from the session's own `rate_limit_event`.
- **Still unverified, needs the owner:** signing in to a second dir (`CLAUDE_CONFIG_DIR=<dir> claude auth login`, interactive in a browser) and whether `--resume` works with `projects/` junctioned to `~/.claude/projects`.
