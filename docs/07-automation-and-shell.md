# Plan: self-improving workflows, queue and drafts, tray, Task Manager grouping

Status: **W1–W4 built** (see "As built" below); **W5 built** (runner wired into the app, triggers, budget guard, built-in templates; see "As built: W5.P1"); **W6 loop built** (manual retro → inbox → apply/revert, see "As built: W6"). Read `00-milestones.md` (hard rules) first. This plan absorbs the queue half of
X1 (`05-feature-plan.md`) and the "per-session composer drafts" and "toast on turn end" items left open in M4b.
Items marked *(verify)* need a recorded fixture or a real check before we rely on them (hard rule 3).

| ID | Feature | Needs | Size |
|---|---|---|---|
| W1 | Message queue (per session) | M4b `LiveSession` | S |
| W2 | Drafts: per-session and unsent new-session drafts, persisted | M4b | S |
| W3 | Tray icon, minimise/close to tray, notifications | nothing | M |
| W4 | `claude` processes grouped under ccx in Task Manager | diagnosis first | S–M |
| W5 | Workflow runner (headless jobs, triggers, goal loops) | W1, W3 (notifications) | L |
| W6 | Self-improvement loop (retros, proposals inbox, evals) | W5, `ccx-config` from `05` | L |

Order: **W2, W1, W4 (diagnosis), W3, W5, W6.** W1/W2 are small and touch the composer only; W3/W4 are platform work
with no shared code; W5 needs a queue and a way to tell you something happened while the window is hidden; W6 builds on W5.

---

## W1. Message queue

Replaces the queue section of X1 (same rules, more detail).

- **Enter while busy queues** instead of keeping the text as a draft. Queued items show as chips above the composer:
  edit (loads back into the composer), remove, reorder (Alt+Up/Down; drag later), **Send now** (interrupts, then sends).
- Each item stores text **and** its attachments (file paths; pasted images stay in memory, as today).
- `LiveSession` owns `queue: VecDeque<Queued>`, so background sessions drain their own queue. The sidebar row shows
  "3 queued".
- **Auto-send rule** on `result`: send the next item only if the result was `success`, the user did not interrupt,
  no permission is pending, and the turn did not end on a usage limit. Otherwise the queue **pauses** with a banner and
  Resume. This keeps the rule that a failed-on-limit turn is never resent automatically.
- Idle-exit must not stop a session with a non-empty, unpaused queue. The live-process cap counts it as busy.
- Persisted with drafts (W2) so a crash or restart does not lose it; restored queues start **paused**.

Tests (mock-claude): queue-then-success sends next; queue-then-error pauses; queue-then-limit pauses; interrupt pauses
and drops nothing; background session drains its queue; GPUI test that typing during an auto-send keeps focus and draft.

## W2. Drafts

Behaviour like Claude Code: switching away or closing never loses what you typed.

- **Per-session drafts**: composer text, cursor, and attachment paths saved on every switch away and restored on return
  (closes the M4b "per-session composer drafts" gap).
- **New-session drafts**: text typed on the home screen of a folder before a session exists is kept per environment
  (`env path -> draft`). Opening "+ New session" in that folder restores it; sending clears it.
- **Storage**: `%APPDATA%\ccx\drafts.json` (separate from `state.json`, which stays small), keyed by session id or
  `new:<canonical env path>`. Written debounced (~1 s after the last keystroke, plus on switch and on quit) with
  temp-and-rename. Empty drafts are removed. Holds the queue from W1 too.
- Pasted images are **not** written to disk (existing rule). A restored draft whose images were lost shows
  "1 pasted image was not kept".
- Sidebar rows with a draft get a small pencil marker; a "Drafts" filter lists them.
- Prompt history: Up arrow on an empty composer walks back through this session's sent prompts (from the transcript,
  no extra storage).

Tests: unit tests for the store (round trip, corrupt file starts empty and keeps the bad file aside, empty draft
removed); GPUI test: type, switch session, switch back, text and cursor restored; type on home, restart app, restored.

## W3. Tray, minimise to tray, notifications

GPUI 0.2.2 has no tray API. Options: the `tray-icon` crate (no webview, but drags in `muda` and expects its own event
loop integration) or a **hand-rolled `ccx-tray` crate** on `windows-sys` (~300 lines). Recommendation: hand-rolled,
consistent with `ccx-proc` and the "light, no runtime" decisions.

Design:

- `ccx-tray` runs its own thread with a message-only window and `Shell_NotifyIconW` (icon from the exe resource).
  Events (`LeftClick`, `MenuItem(id)`) go to the UI through the existing wake-on-first-push queue pattern, so idle CPU
  stays 0. Re-adds the icon on the `TaskbarCreated` message (Explorer restart).
- Menu: Show ccx, New session, "N need permission" (opens the first), Pause all queues, Quit.
- Tooltip and icon badge: idle / working / needs permission (three small icon variants).
- **Window hide/show**: GPUI has no hide call in 0.2.2 *(verify)*. Get the HWND through `raw-window-handle` and use
  `ShowWindow(SW_HIDE/SW_SHOW)` + `SetForegroundWindow`. Check that GPUI stops drawing while hidden (it should get no
  paint messages; measure idle CPU hidden).
- **Settings** (Settings > General): *Close button*: Quit / Hide to tray (default Hide, with a one-time hint);
  *Minimise to tray*: on/off (default off); *Start hidden*: off. Ctrl+Q and tray Quit always quit. Quitting with busy
  sessions asks first (same rule as closing a busy session).
- **Single instance**: named mutex per user; a second `ccx.exe` sends its args (e.g. `--cwd`) to the running one and
  exits, which shows the window. Hot relaunch (`hot.rs`) must release the mutex before starting the new exe.
- **Notifications** (answers the M4b open question): when the window is hidden or unfocused, a tray balloon
  (`NIF_INFO`) for *permission needed* (always), *turn finished* and *queue paused* (opt-in). Clicking it opens that
  session. Balloons avoid WinRT toast registration (needs an AUMID + Start menu shortcut); revisit when M6 adds the
  installer shortcut.

Acceptance: close hides, tray click restores to the same session and scroll position; a background permission while
hidden raises a balloon; idle CPU ~0 % while hidden; no tray icon left behind after quit or crash (Explorer removes
dead icons on hover; we also delete on `Drop`).

## W4. `claude` processes under ccx in Task Manager

Task Manager's Apps view nests processes under an app by **parent process**, not by Job Object. So anything shown as a
separate entry is not a direct (or surviving) descendant of the running `ccx.exe`. Diagnose before changing code:

1. With 2 live sessions, dump the tree (`ccx_proc::tree::snapshot`) and a Task Manager screenshot. Record what the
   CLI really is on this PC (`claude.exe` native, or `claude.cmd` → `node.exe`) and its children (MCP servers, Bash
   tool shells, `conhost`).
2. Likely causes and the fix for each:
   - **Hot relaunch**: the new ccx is started `DETACHED_PROCESS`, and parked sessions are dropped, but sessions started
     before a relaunch may outlive the old parent in edge cases. Fix: the Job Object already kills them; confirm.
   - **Processes spawned by helpers** (future `ccx.exe hook ...` / `mcp-settings` subcommands, `cswap`): they are
     children of `claude`, which is fine; only a detached re-exec breaks the chain.
   - **The CLI re-execs itself detached** *(verify)*: if `claude` hands off to a new process, the parent link is gone.
     Fix: spawn with `PROC_THREAD_ATTRIBUTE_PARENT_PROCESS` cannot help a grandchild, so the fallback is the in-app
     Processes view below.
3. Also give ccx's own entry a clear name: `FileDescription` = "ccx" in the `winresource` version info (Task Manager
   shows that string), so the group reads "ccx" rather than the exe name.
4. **In-app Processes view** regardless of the outcome (Settings > Processes or the context panel): per live session,
   the process tree with private working set and CPU, plus a "Kill" button (kills that session's Job). This is what
   M4b P4 needs for its memory table anyway.

Acceptance: with 2 live sessions, Task Manager shows one "ccx" entry that expands to both `claude` trees; if the CLI
makes that impossible, the finding is written down in `01-findings.md` with the tree dump, and the Processes view ships.

## As built: W1–W4 (2026-12-05)

Code: `crates/ccx-app/src/chat/outbox.rs` (queue + drafts), `chat/shell.rs` (tray, window, notifications, Processes
card), `crates/ccx-tray` (Win32 tray icon, hide/show, minimise hook, single-instance), `ccx_history::Drafts`
(`drafts.rs`), `ccx_proc::tree::{private_bytes, tree_usage}`. Hooks in `chat.rs` are one-liners (pump, submit,
interrupt, switch paths, render).

- **Queue**: as planned. Reorder is a ↑ button per row (no drag, no Alt+Up). Pause reasons: error, no result (process
  died), usage limit, pending permission, user stop, spawn failure. "Send now" interrupts, then sends despite the
  interrupted result (never despite a limit). Restored queues start paused.
- **Drafts**: the store is the single source: a switch writes the outgoing session's draft, the incoming one is read
  back. Written ~1 s after the last keystroke, on switch, on hide and on quit. Up-arrow history and the sidebar pencil marker were added afterwards (see below).
- **Tray**: one icon (no status variants); the tooltip carries the status ("ccx · 1 needs permission, 2 working") and
  the menu lists waiting sessions. Close hides to the tray by default (Settings > Window: close button, minimise to
  tray, notify when Claude finishes). Ctrl+Q and tray Quit quit immediately, without a busy-session confirmation.
- **Hidden windows keep working**: GPUI renders nothing while a window is hidden *or minimised*, and the session
  queues were only drained from `render`, so before this change a minimised ccx also stalled its sessions. The wake-up
  task now calls `pump` itself while the window is not drawn. Checked with a real exe (`--mock`, `perm_allow`): a
  permission arriving after the window was hidden was processed and raised a notification.
- **Single instance**: `Local\ccx-single-instance` mutex; a second launch sends its args to the tray window via
  `WM_COPYDATA` and exits (measured 163 ms); `--cwd DIR` opens a new session there. A relaunch (`--bounds` or
  `--resume-session` present) waits up to 15 s for the old process instead. Mock runs are exempt (tests and screenshot
  runs start several at once) unless `--single-instance` is passed; `--new-instance` opts out.
- **Task Manager (W4) finding**: ccx's `claude.exe` processes are already direct children of `ccx.exe` (tree dump,
  2026-12-05). The separate `claude.exe` entries are the official Claude desktop app (its main exe is also called
  `claude.exe`; its parent has exited) and its own Claude Code sessions. So no spawn change was needed. Built: version
  info `FileDescription`/`ProductName` = "ccx" (`build.rs`), and a Processes card in the context panel (per session:
  pid, process count, private bytes = commit size, not private working set). Not yet confirmed by a Task Manager
  screenshot.
- Tests: 6 in `chat::outbox::tests` (pause rules; queue after success, after error + Resume, after a usage limit;
  per-folder new-session drafts; draft survives a live switch), 3 in `ccx-tray`, 3 in `ccx-history` drafts, 1 in
  `ccx-proc`. Mock scenario `error` added to `mock-claude`.

---

## W5. Workflow runner

The base for "self-improving" work: repeatable jobs that run `claude` with a prompt, check the result, and report.
Modelled on how Claude Code is used internally for automation (headless `claude -p` jobs, loops that run until a check
passes, scheduled routines, review passes), but local and inside ccx's rules.

### Workflow spec

One file per workflow in `%APPDATA%\ccx\workflows\<name>.toml` (global) or `<repo>\.ccx\workflows\` (per project):

```toml
name = "fix-failing-tests"
env = "."                       # folder; "." = the repo the file lives in
model = "sonnet"
permission_mode = "default"     # never bypassPermissions (hard rule 5)
allowed_tools = ["Read", "Grep", "Edit", "Bash(cargo test:*)"]
trigger = { manual = true }     # or { schedule = "0 9 * * 1-5" }, { on = "session_end" }, { on = "git_commit" }
budget = { max_turns = 8, max_minutes = 30, stop_if_5h_usage_over = 80 }

[[step]]
prompt = "Run `cargo test --workspace`. If anything fails, fix it."
check = "cargo test --workspace"   # exit 0 = done; otherwise feed the output back and loop
max_iterations = 3                 # generalises hot.rs MAX_AUTO_FIXES

[[step]]
prompt = "Summarise what you changed in five bullets."
```

- Steps go through the **W1 queue** of a dedicated live session, so the same pause rules apply (error, limit,
  interrupt, pending permission → pause, never auto-resend).
- **Goal loop** (`check`): after a step, ccx runs the check command (hidden, via `ccx-proc`, with a timeout); non-zero
  exit sends "The check failed:\n<last 200 lines>" back as the next turn, up to `max_iterations`. `hot.rs`'s
  rebuild-and-fix loop becomes the first built-in workflow.
- **Permissions stay interactive.** A job that hits a permission request parks and raises the W3 notification. Tools
  listed in `allowed_tools` are passed as `--allowedTools`; nothing else is pre-approved. No skip-permissions flag ever.
- **Budget guard**: stops before a step if the session would exceed `max_turns`/`max_minutes`, or if the active
  account's 5h usage (from `ccx-accounts`, read-only) is over the threshold. Never switches accounts (hard rule 4).
- **Triggers**: manual (palette, sidebar "Workflows" section), schedule (in-process timer only while ccx runs; next run
  computed once, so no polling), `session_end`, `turn_end`, and `git_commit` (from X2). Scheduled runs that were missed
  while ccx was closed run once on start only if the workflow says `catch_up = true`.
- **Isolation**: optional `worktree = true` runs the job in a git worktree (X2c) so it never edits the folder you are
  working in; without X2c the job refuses to run in a folder that has another live session.
- **Run records**: `%APPDATA%\ccx\runs\<workflow>\<timestamp>.json` (session id, steps, check outputs, cost and tokens
  from `result`, outcome). The run opens as a normal session in the sidebar under "Workflows".

### Built-in workflows (shipped as editable templates)

| Name | Does |
|---|---|
| `rebuild-and-fix` | `hot.rs` loop expressed as a workflow |
| `test-until-green` | goal loop on the project's test command |
| `review-diff` | review the uncommitted diff, write findings to a file, no edits (`allowed_tools` read-only) |
| `session-retro` | the W6 retro (below) |

### As built: W5.P0 core (2026-12-05)

New crate `crates/ccx-workflow` (no GPUI, no session code), 15 tests:

- `spec.rs`: TOML parser for the format above, strict (`deny_unknown_fields`). Refuses `bypassPermissions`/`dontAsk`,
  empty prompts, `max_iterations` without a check or outside 1..=10, more than one trigger, non-five-field cron, and
  `env = "."` in a global file. `load_dir` returns one result per file, so a bad file never hides the good ones;
  duplicate names are errors. `Source::of_file` treats `<repo>\.ccx\workflows\` as a project file.
- `runner.rs`: pure state machine (`start`, `turn_ended`, `check_done`, `resume`, `stop` → `Action`). Same pause rules
  as the W1 queue (error, usage limit, interrupt, no result); Resume resends the paused prompt, nothing resends on its
  own. Budget guard before every send: `max_turns`/`max_minutes` end the run, the 5h usage threshold pauses it. A
  check still failing after its last round ends the run as `check_failed`.
- `check.rs`: runs the check through `cmd.exe /d /s /c` hidden, in a kill-on-close Job Object, with a timeout; merged
  output, last 200 lines / 12 000 chars kept. The job is terminated after every check, so nothing it started survives.
- `record.rs`: `RunRecord` JSON under `%APPDATA%\ccx\runs\<workflow>\<started ms>.json`, atomic write, `list` newest
  first.

Not yet: wiring into `ccx-app` (a job session, the Workflows sidebar, feeding `result` cost into the record), porting
`hot.rs` to `rebuild-and-fix` (its build step renames the running exe aside, so it needs a "built-in check" hook
rather than a shell command), and the built-in templates. The mock test ("failing check loops twice then passes") is
covered at the runner level; an end-to-end mock-claude test comes with the app wiring.

### As built: W5.P1, app wiring (2026-12-06)

Code: `crates/ccx-app/src/chat/workflows.rs`, `ccx_workflow::{cron, builtin}`, `SessionConfig::allowed_tools`.

- **A run is a normal live session**, created parked (the session on screen stays where it is) and driven by a
  `Runner`: steps are sent with `submit`, `result` events become `TurnEnd`s from the outbox drain, the `check` runs on a
  worker thread (`run_check`, hidden, in a Job Object) and wakes the UI when done. Cost is summed per turn into the
  record, which is written after every action to `%APPDATA%\ccx\runs\`. Closing the session stops the run.
- **Spawn flags**: `allowed_tools` → `--allowedTools a,b` (the only pre-approval; no skip-permissions path exists),
  `model`, `permission_mode` (never bypass), `worktree = true` → `--worktree`. Permissions stay interactive: a pending one
  raises the usual tray balloon; pauses and finishes raise one too.
- **Pause rules** as the queue: error, usage limit, interrupt (Stop on the session) or a dead process pause the run;
  Resume resends the paused prompt, nothing resends on its own. Budget guard (`max_turns`, `max_minutes`, 5h usage from the
  accounts card) runs before every send.
- **Triggers**: manual (card), `schedule` (five-field cron, local time, `ccx_workflow::cron`; one timer armed to the next
  slot, re-armed on every change and at most hourly, a late wake-up fires a slot once), `catch_up = true` (one run on
  launch if a slot was missed since the last run record), `session_end` and `turn_end` (workflows whose folder is the
  folder of the session that ended / finished a turn; runs started by workflows never trigger more). `git_commit` is not
  wired (needs X2). Only global workflows and the folder on screen's `.ccx\workflows` are loaded, so a project
  schedule runs while ccx has that folder open.
- **Isolation**: without `worktree = true` a run refuses to start while another session in its folder is working or
  waiting for a permission (not "has another live session", which would block every manual run).
- **UI**: the **Workflows card** in the context panel: definitions (Run, Copy to my workflows for built-ins), file errors,
  and the last 6 runs with status, step/try, turns, cost, Open / Resume / Stop.
- **Built-in templates**: `rebuild-and-fix` (a plain `cargo build` check, not a port of `hot.rs`, whose build step needs
  a built-in check hook), `test-until-green`, `review-diff`. `session-retro` is the W6 manual retro, not a workflow.
- Tests: 6 in `cron`, 1 in `builtin`, 3 + 2 end to end in `chat::workflows` (mock-claude: a check that fails twice loops
  twice then passes; an error result pauses until Resume), 1 in `ccx-session` for the flag. Fixed on the way: `check`
  ran in the Windows directory when the folder was a `\\?\` path (cmd.exe cannot start there).

### W1–W3 follow-ups built with it
Sidebar pencil (✎) on saved sessions that have an unsent draft; **Up** on an empty message box walks back through the
session's sent prompts (Down walks forward, ends empty; from the transcript, nothing stored). The quit confirmation for
busy sessions already existed (`request_quit`); the "As built" note above is out of date on that. Not built: tray icon
status variants (the tooltip carries the status).

### As built: W6 loop, manual retro (2026-12-05)

The loop runs end to end for one session at a time: **signals → retro → inbox → Accept / Reject / Revert**.

- `ccx_workflow::signals`: from the saved history (read-only, no tokens) counts corrections (a user turn *starting*
  with no/don't/actually/instead/stop/wrong/…, never the first prompt, "no worries" excluded), interrupts,
  denials (ccx's deny text, the terminal CLI's, "User denied"), failed tool calls, and the *same* failing call repeated.
  Keeps up to 8 excerpts per kind as evidence. `repeated_instructions` finds sentences typed in ≥ 3 of the folder's
  last 20 sessions. `worth_a_retro`: ≥ 2 corrections+interrupts, ≥ 3 denials, ≥ 2 repeats or ≥ 5 tool errors.
  Checked on real history (`cargo run -p ccx-workflow --example signals -- <history dir> 40`): tool errors dominate
  (up to 23 in one session); corrections and interrupts are rare.
- `ccx_workflow::retro`: one `claude -p --output-format json --json-schema … --tools "" --no-session-persistence
  --max-budget-usd 0.25 --model sonnet` run, prompt on stdin, from `%TEMP%\ccx-retro` (so the project's context is not
  loaded twice). Verified shape: fixture `fixtures/claude/retro_json_schema.json` (answer under `structured_output`).
  Kinds: `claude_md`, `permission_rule`, `note` (skill edits and memory are not built). Proposals must cite evidence
  numbers; broad or destructive allow rules are dropped by `allow_rule_ok` whatever the model says. Previously rejected
  (or reverted) and accepted proposals for the folder are in the prompt so they are not proposed again.
- `ccx_workflow::inbox`: `%APPDATA%\ccx\improvements.json`. Accept: CLAUDE.md lines are appended under
  `## Learned from retros` (line endings kept); allow rules go to `<repo>\.claude\settings.local.json`
  `permissions.allow` (a file that does not parse is never rewritten). The target is backed up to
  `%APPDATA%\ccx\backups\` first. Revert removes exactly what was added, so later hand edits survive; if the added text
  was changed, it refuses and names the backup. Accept records the folder's mean friction over its last 10 sessions as
  a baseline.
- App: session menu → **Run retro** (disabled while that session is working); the **Improvements** card in the context
  panel lists this folder's pending proposals (kind, text, why, evidence quotes) with Accept / Reject, and the last 3
  accepted with Revert. An allow rule needs a second click. `--mock` answers retros from mock-claude (no tokens).
  **Edit** (added later the same day) swaps the text for an editor: Enter or Save stores it and the proposal stays
  pending; Accept while editing saves first. `Inbox::edit` applies the accept-time checks, so an edit can never widen
  an allow rule; a refused edit keeps the editor open with the typed text.
- Tests: 15 more in `ccx-workflow` (signals, retro parsing and rule checks, inbox apply/revert/CRLF/broken settings),
  plus one end-to-end test through mock-claude (history file → inbox).

Also built (2026-12-06): the accepted rows show "friction a → b/session (n since)": the mean over the folder's sessions written after the accept, shown once ≥ 3 exist (`improve::friction_since`, cached a minute).

Reject now opens a one-line reason box (Enter or Reject confirms; empty is fine) and the reason goes into later retro prompts.

Automatic retros (built 2026-12-06): the Self-improvement view has a per-folder "Automatic retros" toggle (`auto_retro` in settings.json, off by default). When a session in such a folder is closed, its saved history is scored locally and, only if `worth_a_retro`, one capped retro runs in the background, at most once an hour per folder; proposals go to the inbox and a notice appears, nothing is applied.

Not built yet: skill
edits/evals (W6.P2), and a screenshot pass of the card. Global `~/.claude/CLAUDE.md` is never a target (open question 4).

### As built: better self-improving workflows (2026-12-06)

- **Engine**: a step may have `on_fail`, a prompt sent once when its check still fails after the last round (then the run ends `CheckFailed` as before). Prompts expand `{{project}}` (folder name), `{{past_runs}}` (`record::summarize`: the last 5 runs of that workflow in that folder, with the last failing output) and `{{check_output}}` (the latest check's tail). `record::RunStats` totals runs, completions, stuck runs, mean turns and cost.
- **Templates are project-aware**: `builtin::detect` reads Cargo.toml, package.json, go.mod, pyproject.toml or a .sln/.csproj, and `builtin::templates_for(folder)` builds `fix-build`, `test-until-green`, `fix-lint` (when the ecosystem has a default linter) with that project's commands and exactly those `Bash(...)` rules. `test-until-green` and `fix-build` read earlier failures and, when stuck, write `.ccx/last-failure.md`. `review-diff` and a new read-only `claude-md-audit` (stale, vague, missing lines; writes `CLAUDE.audit.md`) work in any folder. An unrecognised folder gets only those two.
- **Retro signals**: `BigOutput` (a successful tool result over 20,000 characters) and `RepeatedRead` (the same Read/Grep/Glob again with no edit or Bash call in between) count as `waste()`, not friction, so the before/after friction figure is unchanged. Three of either make a session worth a retro, and the prompt tells the model to answer with a short filtering rule rather than an allow rule.
- **New proposal kind `workflow`**: the retro may propose a complete workflow file when the same routine is done by hand again and again. `retro::workflow_proposal` vets it harder than a hand-written file (manual trigger, `env = "."`, no worktree/model/permission_mode, only narrow `allowed_tools`, `check` limited to one known build/test/lint program with no shell operators). Accept writes `<repo>\.ccx\workflows\<name>.toml` and never overwrites; Revert deletes it only if it is unchanged; Edit re-runs the vetting.
- **Self-improvement view**: the Improvements card in the context panel is now a one-line summary with Review / Open. The view (`chat/improve_view.rs`) shows friction and wasted context per session as bars with a marker where each accepted change landed, the proposals to review (Accept / Edit / Reject, Run retro on this session), the changes in use with friction before and after and Revert, rejected and reverted ideas, and every workflow's run stats with Run.

## W6. Self-improvement loop

Idea: the agent's environment gets better from its own history. Each session leaves evidence of friction; a retro
turns that into small, reviewable changes to the things that shape the next session (CLAUDE.md, skills, permission
rules, prompts, workflows). **Nothing is applied without your approval** by default.

### 1. Signals (cheap, computed locally from transcripts, no tokens)

From the session transcript ccx already parses (`ccx-session`, `ccx-history`):

- Permission denials and "deny with message" text; tools allowed over and over (candidate allow rules).
- User corrections: a user turn right after an assistant turn that starts with "no", "don't", "actually", "instead",
  or an interrupt followed by new instructions.
- Rewinds and edit-and-resend (strong "that was wrong" signal), Undo on the Edited-files card.
- Failed checks / builds and how many iterations a goal loop needed.
- Repeated instructions: the same sentence typed in 3+ sessions in one folder (candidate CLAUDE.md line).
- Cost per turn, cache misses (ledger from `03-token-saving.md`).

Stored per session in `%APPDATA%\ccx\signals\<session>.json`. A sidebar "Insights" view shows the trends per folder.

### 2. Retro (one short `claude` run)

Trigger: `session_end` for sessions with enough signal (e.g. ≥ 2 corrections or ≥ 3 denials), or manual
("Run retro" on a session). The `session-retro` workflow gets the signals plus the relevant transcript excerpts (not
the whole transcript, to keep it cheap) and the current CLAUDE.md / skill list, and must answer in a fixed JSON schema:

```json
{ "proposals": [
  { "kind": "claude_md", "scope": "project", "diff": "...", "why": "corrected 3 times: use rtk for cargo output" },
  { "kind": "permission_rule", "rule": "Bash(cargo test:*)", "why": "allowed 9 times this week" },
  { "kind": "skill_edit", "skill": "loom-compiler-stress-test", "diff": "...", "why": "..." },
  { "kind": "prompt", "name": "...", "body": "..." },
  { "kind": "memory", "file": "...", "body": "..." }
]}
```

Read-only tools only; the retro never edits files itself.

### 3. Proposals inbox

- Sidebar "Improvements" with a count. Each proposal shows a diff, the evidence (links that jump to the exact
  messages), and Accept / Edit / Reject.
- Accept applies through the `ccx-config` safe writer from `05` (backup, atomic write, refuse if the target no longer
  parses). Permission rules go through X5's editor rules; nothing can add `bypassPermissions`, hooks that run commands,
  or MCP servers without the full X6 confirmation.
- Reject with a reason is itself a signal: rejected ideas are fed to later retros so they are not proposed again.
- Optional auto-accept, per kind, off by default, and never for permission rules, hooks or MCP.

### 4. Measure whether it helped

- Every accepted change records a baseline (that folder's correction rate, denials, turns-to-green over the last N
  sessions). After the next N sessions, the inbox shows "since this change: corrections 2.1 → 0.8 per session" or
  flags it for revert. One-click revert uses the backup.
- **Skill evals** (for skill edits): a skill can carry `evals/*.toml` cases (prompt + check command or expected
  substring). The `eval-skill` workflow runs old vs new skill on each case in a throwaway worktree and reports pass
  rates and tokens before the edit is offered. Budget-capped; mock-claude covers the runner in tests.

### 5. Guardrails (in addition to the hard rules)

- A retro is an LLM reading transcripts that may contain prompt-injected text (web pages, files). So proposals are
  data, never executed, always shown as a diff, and the writer allowlists targets: CLAUDE.md files, skills, ccx
  prompts and workflows, `settings.json` permission `allow` entries (with confirmation). Never credentials, accounts,
  hooks or `deny` rule removal.
- Retros cost tokens: off by default, per-folder opt-in, with the W5 budget guard and a weekly cap.
- Everything is local; nothing leaves the machine except the normal `claude` turns.

### Phases

| Phase | Deliverable | Done when |
|---|---|---|
| W5.P0 | Spec parser, runner, goal loop, run records; `rebuild-and-fix` ported | mock test: failing check loops twice then passes; limit result pauses |
| W5.P1 | Triggers (manual, schedule, session_end), budget guard, Workflows sidebar | mock test: schedule fires once; usage over threshold blocks a step |
| W6.P0 | Signal extraction + Insights view | unit tests over recorded transcripts (corrections, denials, rewinds) |
| W6.P1 | Retro workflow + JSON schema + inbox + safe apply/revert | mock scenario `retro` returns proposals; accept writes with backup; reject recorded |
| W6.P2 | Before/after metrics, skill evals | eval runner test with mock-claude; metrics shown for an accepted change |
| W6.P3 | Opt-in real run on this repo | one real retro on a real ccx session; proposals reviewed by the owner |

---

## Verify first

1. GPUI 0.2.2: window hide/show and raw HWND access; that a hidden window draws nothing (idle CPU).
2. How `claude` runs on this PC (native exe vs `.cmd` → node) and whether it re-execs detached (W4).
3. `--allowedTools` with patterns like `Bash(cargo test:*)` in `-p` stream-json mode, and how it merges with the user's
   settings (shared with X0.5 item 4).
4. That a `result` event distinguishes a usage-limit end from other errors well enough for the pause rule (fixture).
5. Single-instance hand-off interacting with `hot.rs` relaunch.

## Open questions for the owner

1. Close button default: hide to tray (proposed) or quit?
2. Retros: per-folder opt-in (proposed) or on for every folder?
3. Workflow files per project in `.ccx/workflows/` (committable, shareable) as well as global, or global only?
4. Should W6 also propose edits to your global `~/.claude/CLAUDE.md`, or only project files?
