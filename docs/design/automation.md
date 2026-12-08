# Automation and shell (W1 to W6)

Open items are in [../roadmap/features.md](../roadmap/features.md#automation).

## W1. Message queue

`chat/outbox.rs`. Enter while a turn runs queues the message, with its attachments. Rows can be cancelled (the message
goes back into the message box), moved up, or sent now (interrupts first). Background sessions drain their own queues, and a session with an unpaused queue
counts as busy.

The next item is sent only after a successful result. The queue **pauses** on an error, a dead process, a usage limit
(including a turn that only [wrapped up past one](sessions.md)),
a pending permission, a user stop or a spawn failure; Resume continues it. Restored queues start paused.

## W2. Drafts

`ccx_history::Drafts`, `drafts.json`. Each session keeps its own draft, including unsent new sessions (several in
one folder stay separate); switching or quitting never loses typed text. Pasted images are not written to disk. Saved
sessions with a draft show a pencil, and
Up on an empty message box walks back through sent prompts.

## W3. Tray and window

`ccx-tray` (Win32, no extra crates), `chat/shell.rs`.

- Close hides to the tray by default; minimise-to-tray is optional. Ctrl+Q and tray Quit quit.
- The tooltip carries status ("1 needs permission, 2 working") and the menu lists waiting sessions.
- Permission requests always notify when the window is hidden or unfocused; "turn finished" is opt-in.
- GPUI draws nothing while a window is hidden or minimised, so the wake-up task pumps sessions itself then.
- **Single instance** (named mutex): a second launch forwards its arguments and exits; `--cwd` opens a session there.
  Relaunches wait for the old process. Mock runs are exempt; `--new-instance` opts out.

## W4. Processes

ccx's `claude.exe` processes are already direct children of `ccx.exe`. Separate `claude.exe` entries in Task Manager
belong to the official desktop app. The exe's version info says "ccx", and a Processes card shows per-session pid,
process count and private bytes.

## W5. Workflows

`ccx-workflow` (pure, tested) and `chat/workflows.rs`. A workflow is a TOML file in `%APPDATA%\ccx\workflows\` or
`<repo>\.ccx\workflows\`:

```toml
name = "fix-failing-tests"
env = "."                       # project files only
model = "sonnet"
permission_mode = "default"     # bypassPermissions and dontAsk are refused
allowed_tools = ["Read", "Grep", "Edit", "Bash(cargo test:*)"]
trigger = { manual = true }     # or { schedule = "0 9 * * 1-5" }, session_end, turn_end
budget = { max_turns = 8, max_minutes = 30, stop_if_5h_usage_over = 80 }

[[step]]
prompt = "Run `cargo test --workspace`. If anything fails, fix it."
check = "cargo test --workspace"   # exit 0 = done, otherwise the output goes back to Claude
max_iterations = 3
on_fail = "Write what is still failing to .ccx/last-failure.md."

[[step]]
prompt = "Summarise what you changed in five bullets."
```

- **A run is a normal, parked live session.** `allowed_tools` is the only pre-approval; permissions stay interactive.
- Pause rules match the queue. The budget guard runs before every send. Accounts are never switched.
- `check` runs hidden in a Job Object with a timeout; the last 200 lines are kept.
- Schedules fire only while ccx runs (`catch_up = true` runs one missed slot on launch).
- Without `worktree = true`, a run refuses to start while another session in the folder is busy or waiting.
- Prompts expand `{{project}}`, `{{past_runs}}` and `{{check_output}}`.
- Records go to `%APPDATA%\ccx\runs\`, with turns and cost.
- **Built-in templates** follow the project type (Cargo, npm, Go, Python, .NET): `fix-build`, `test-until-green`,
  `fix-lint`, plus `review-diff` and `claude-md-audit` (read-only) anywhere.

## W6. Self-improvement loop

Evidence from sessions becomes small, reviewable changes. **Nothing is applied without approval.**

1. **Signals** (`signals`, local, no tokens): corrections, interrupts, denials, failed and repeated calls, repeated
   instructions across sessions. Oversized outputs and repeated reads count as waste, not friction.
   Claude reporting that another session got in the way (its edits, build or commit) is its own signal, in neither. Output a filter held back that a later
   call had to fetch (`recovery`: an unfiltered re-run, a saved full output opened, a refused read done anyway) counts
   as waste. Calls auto mode gave no verdict on because a hook rewrote them after review are skipped: ccx handles
   those, not the user. Other failures from the user's own setup (hooks, permission rules) still count.
2. **Retro** (`retro`): one capped `claude -p` run on sonnet with no tools and no saved session, answering a JSON
   schema (`fixtures/claude/retro_json_schema.json`). It may propose fixes to the user's own setup, but never a
   hook change or one-call-per-response batching to dodge auto mode's no-verdict failures. A session with enough friction suggests one, until a retro has run on it (recorded in `improvements.json`): after that it is never suggested again and gets no automatic one, though the session menu can still run one. Clicking the "Retro suggested" chip asks "Run a retro?" first (Run or Cancel). Run it from the session menu, or automatically per folder
   (`auto_retro`, off by default, only when the signals justify it, at most hourly).
   A git worktree counts as its project throughout: proposals are filed under (and applied to) the main checkout, and
   the Improvements card, trend, friction before and after and `auto_retro` include its worktrees' sessions, also
   after a `.claude/worktrees` folder is removed.
3. **Inbox** (`improvements.json`): kinds are CLAUDE.md line, permission allow rule, note, and workflow file. Each
   shows its evidence with Accept, Edit, Reject (with a reason fed to later retros) and Revert. Accepted and rejected proposals expand to show why they were made and their evidence (older rejected ones are counted, not listed). Targets are backed up
   first.
4. **Measure:** accepted changes show friction per session before and after.

**Guardrails.** Transcripts may contain injected text, so proposals are data and are never executed. Broad or
destructive allow rules are dropped whatever the model says; proposed workflows are manual-trigger only with narrow
tools and a single known check program. Credentials, accounts, hooks, `deny` rules and the global CLAUDE.md are never
targets.
