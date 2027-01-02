# CLI findings

Verified behaviour of the `claude` CLI and `cswap`. "Verified" means observed from real output, recorded in
`fixtures/` where possible. Re-check anything hidden from `--help` after a CLI upgrade. Open checks are listed in
[../roadmap/verification.md](../roadmap/verification.md).

## stream-json protocol (CLI 2.1.336, 2026-12-05)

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
  - `result` (`success` or `error_during_execution`): `session_id`, `total_cost_usd`, `usage`, `is_error`. Since about CLI
    2.1.357 `is_error` can be true on a turn that worked: `terminal_reason` is then `completed` and no `api_error_*` is set
    ([audit](retro-audit-2026-12-26.md)).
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
- `permission_suggestions` drive the "allow for session" button.
- Read-only Bash (`echo`) was auto-allowed and raised no prompt, so the prompt set is decided by the CLI's rules and mode.
- We never pass `--dangerously-skip-permissions`. The default mode is `default`.

### Other control requests

- `{"type":"control_request","request_id":"init1","request":{"subtype":"initialize"}}` returns a `control_response`
  with the `commands` list (slash commands/skills). Useful for a slash-command picker.
- `interrupt` works: `{"request":{"subtype":"interrupt"}}` ended the turn with `result/error_during_execution`
  (`fixtures/claude/interrupt.jsonl`) and the process stayed usable.

### Session history

- Stored at `~/.claude/projects/<cwd with : \ / . replaced by ->/<session-id>.jsonl`. Read-only for us.
  `CLAUDE_CONFIG_DIR` is unset here, so the default is used.
- A `--no-session-persistence` run writes nothing; the other probes each created a `.jsonl`.
- Renames: the CLI appends `custom-title` lines and `claude --name <n>` sets one at spawn. ccx reads them and keeps its
  own renames in `state.json`. It never edits history files.

## Live model and permission-mode changes

- **`set_model` and `set_permission_mode` verified** (`fixtures/claude/set_options.jsonl`): requests
  `{"subtype":"set_model","model":"sonnet"}` and `{"subtype":"set_permission_mode","mode":"acceptEdits"}` return
  `success` (`{model:"claude-sonnet-5-5"}` / `{mode:"acceptEdits"}`) and the next turn's `init` and `modelUsage` use the new
  values. The pickers change a live process with no restart (only "default model", which has no alias to send, respawns).

## Conversation rewind and fork

`claude -p --resume <id> --resume-session-at <assistant-uuid> --fork-session` continues from that message in a new
session. Verified with real haiku runs: two turns (PINEAPPLE, then MANGO), resumed at turn 1's assistant uuid, asked for
the secret words: the model answered only PINEAPPLE, the fork got a new session id, and the original history file still
contained MANGO (unchanged). Without `--fork-session` the same session id is reused (not used by ccx). The flag is
not listed in `--help`, so re-check it after CLI upgrades. The uuid to use is the top-level `uuid` of the stream-json
`assistant` line; it equals the `uuid` in the history jsonl (checked). ccx continues from the last assistant uuid of the
latest earlier turn; rewinding to before the first message starts a brand-new session.

## Permission modes, usage, cache and image limits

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

## Thinking text, context window, appended system prompt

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

## Images, questions, usage limits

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
- **Wrap-up past a limit** (2026-12-07, read from the CLI 2.1.337 bundle, not recorded from a real run): when a limit is
  reached the server can grant a grace window. The CLI then tells the model to "finish or checkpoint" (a hidden meta
  message) and sets `rate_limit_info.rateLimitGraceActive: true` on `rate_limit_event`; the field is omitted otherwise.
  `overageStatus` `allowed`/`allowed_warning` alongside it means usage credits take over afterwards. The flag names no
  window, so ccx takes the used-up one from `unifiedWindows`. Since the requests are still served, ccx expects such a turn to end as a success rather than a limit
  failure (inferred, not observed).

## Worktree sessions

- `-p --worktree` creates `<repo>\.claude\worktrees\<random-name>` on a branch `worktree-<name>` and the `init` event's
  `cwd` is that folder. The repo has to have a commit. The main repo then shows `.claude/` as untracked (not ignored for you).
- `--resume <id>` finds the session from the main repo folder and from the worktree folder, and the resumed `init.cwd` is the
  worktree, so ccx keeps using the environment folder as its cwd. `--worktree` is only passed for a fresh session.
- Base commit (CLI 2.1.346, 2026-12-13): by default the worktree starts at `origin/HEAD`, so commits not pushed are
  missing from it. `--settings '{"worktree":{"baseRef":"head"}}'` starts it at the local `HEAD`. Checked in a throwaway
  repo with one unpushed commit, an empty `CLAUDE_CONFIG_DIR` and no message sent (no account, no tokens). ccx passes it.
- Resuming after the worktree was removed (CLI 2.1.346, 2026-12-22): from the main repo folder, `--resume <id>` still finds
  the session in the removed worktree's project directory and keeps appending to that file. `init.cwd` is then the main
  repo folder, and stderr says `Notice: the worktree <path> for this session no longer exists; continuing in the current
  directory without worktree isolation. The worktree binding has been cleared.` With the worktree present, the same
  resume reports the worktree as `init.cwd`, but only if the transcript holds a `worktree-state` record (a transcript
  without one resumes in the process's folder). Checked in a throwaway repo under `D:\ccx-probe\resume-removed` with a
  hand-written transcript, an empty `CLAUDE_CONFIG_DIR` (no login, so the one message sent was never answered by a model:
  no tokens).
- Merge and Remove are in the Git card, see [../design/features.md](../design/features.md) (X2).

## UserPromptSubmit hook (new session from Remote Control)

Step 0 probe (real CLI 2.1.336, `-p` stream-json, inline `--settings` hook, no phone yet), fixture
`fixtures/claude/hook_prompt_block.jsonl`:
- A `UserPromptSubmit` hook receives `{session_id, cwd, permission_mode, prompt, prompt_id, transcript_path, ...}` on stdin
  and, without `args` ([below](#how-the-cli-starts-hooks-cli-21358-2027-01-02)), runs through Git Bash (so
  `'C:/path/ccx.exe' hook new-session` quoting works; `cmd /c` did not and the prompt went to the model, which cost a few
  tokens).
- Answering `{"decision":"block","reason":"..."}` stops the prompt: no model call (`num_turns` 0, zero usage) and the
  CLI emits `system/informational` with `prompt_submit_outcome {kind: blocked_by_hook, prompt_kept: false, reason}`.
- `session_id` in the hook input equals the `system/init` session id, which is how ccx finds the parent session.
- **Verified from a phone (2026-12-07, owner's report):** `ccx new` sent from a Remote Control client works end to end:
  the hook fires for prompts typed there and the new session is started.

## Hooks do not fire on failed Edit validation (CLI 2.1.337)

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

## Hooks after a failed Bash call (CLI 2.1.339, 2026-12-08)

Real haiku runs, `-p` stream-json, inline `--settings` with probe hooks that log their input; six runs, about $0.02
in total. The global `rtk` PreToolUse hook was on, as it is on this machine.

- **A non-zero exit fires `PostToolUseFailure`, not `PostToolUse`.** Its input has `error` (`"Exit code 3\n<output>"`)
  and `is_interrupt`, and no `tool_response`. A zero exit fires `PostToolUse`.
- **`additionalContext` from `PostToolUseFailure` reaches the model** (with `hookEventName: "PostToolUseFailure"`): it
  quoted a canary string from it verbatim.
- **Post hooks see the command after a PreToolUse hook rewrote it.** Claude wrote `cargo build`, and
  `PostToolUseFailure` received `rtk cargo build`. PreToolUse hooks receive the original. So `if: "Bash(cargo *)"`
  never fired after a rewritten build, while the unfiltered hook did. ccx's output filter rewrites the same way
  (`'<ccx.exe>' filter -- cargo build`).
- **A leading `*` works in an `if` rule and also matches nothing.** `Bash(*cargo *)` matched `rtk cargo build` on
  `PostToolUseFailure` and plain `cargo --version` on `PostToolUse`, and not `echo cargo-free`. `Bash(* cargo *)`
  matched the rewritten form too. `if` rules do filter on `PreToolUse`, `PostToolUse` and `PostToolUseFailure`.
- **End to end:** with `ccx hook guard` on `PostToolUseFailure` under `Bash(*cargo *)` and a ledger entry from another
  session for the broken file, the failed `cargo build` brought the guard's line into context. Asked what it would do,
  haiku said it would leave the file to that session and ask first, instead of fixing the error.
- `--allowedTools "Bash(cargo *)"` (and `Bash(cargo:*)`) still answered "This command requires approval" for
  `cargo build` in `-p` mode; `--allowedTools Bash` ran it. Not looked into further.

## Chained Bash commands and the output filter (CLI 2.1.339, 2026-12-08)

`tools/spike_chain_filter.py`: haiku, five one-turn sessions through `cswap run` on a non-active account, in a scratch
git repo, `--permission-mode default`, `--setting-sources project` (no user rules, no global rtk hook), only ccx's
PreToolUse hook in `--settings`, every permission prompt denied.

- **`cd <subdir> && git status` asks** with no rules, as does `cd .. && git status`. So a `cd` part is not "allowed
  anyway", even into a subfolder of the session's folder, and ccx's chain filter needs an allow rule for it.
- **With ccx's hook, `cd sub && git status && git log -n 2` (with `cd` covered) is rewritten part by part and runs
  without a prompt.** The model's tool input stays as written, and the output shows `cd` applied (paths relative to
  `sub`), no `git status` hints and condensed log entries. The same goes for an absolute `cd "<repo>/sub"`. Both runs
  used the first build, which still treated a `cd` inside the folder as allowed. That is why they ran unprompted, and
  why that rule was dropped.
- **`git status && git push --dry-run` is left alone by the hook, and the CLI asks** for the whole line.

## One Bash call can run every `if`-filtered hook (2026-12-08)

Seen in a live ccx session, not a probe. One Bash call (`cargo test --workspace 2>&1 | grep ...; echo "exit
${PIPESTATUS[0]}"; grep ...; git diff --stat`) that had to wait for the build lock brought 13 identical `[ccx lock]`
lines into context, one per hook run. Simpler commands before and after brought one. The reason, checked on 2027-01-02:
the CLI runs every hook, whatever its `if` rule says, when it cannot parse the command (a loop, a heredoc). A hook with
several `if` entries must therefore expect parallel runs for the same `tool_use_id`.

## Hooks on the PowerShell tool (CLI 2.1.339, 2026-12-08)

`tools/spike_ps_lock.py`: two real haiku runs (`-p` stream-json, inline `--settings`, `--allowedTools PowerShell`,
`--disallowedTools Bash`, the global `rtk` hook on), two turns each, about $0.03 in total. Probe hooks on `PreToolUse`,
`PostToolUse`, `PostToolUseFailure` and `PermissionDenied` (matcher `PowerShell`) logged their input around ten
commands, beside the real `ccx hook build-lock` under `PowerShell(*cargo *)`. Both runs gave the same results.

- **`if` rules filter PowerShell calls like Bash ones.** `PowerShell(*cargo *)` and `PowerShell(cargo *)` did not
  start for `echo cargo-free`; a rule that matches nothing (`PowerShell(zzz-never *)`) never started, including for
  `$v = 1; cargo --version` and a chain with a `{ }` script block. So no "every rule matches" here.
- **Matching ignores case and reads each part of a chain.** `Cargo --version`, `& cargo --version`,
  `$v = 1; cargo --version` and `Get-ChildItem | ForEach-Object { $_.Name }; cargo --version` all matched
  `PowerShell(cargo *)`, not only `PowerShell(*cargo *)`.
- **No hook rewrote PowerShell commands:** each Post hook saw the command its PreToolUse saw.
- **`tool_input`** held `command` and `description`; Haiku added `timeout: 600000` to `cargo build` once, unasked, so the
  tool takes a timeout of at least 10 minutes. Its default was not seen.
- **A non-zero exit fires `PostToolUseFailure`** (`error: "Exit code 3"`, `is_interrupt: false`).
- **No Post event at all** for a call a PreToolUse hook refused (`permissionDecision: deny`), nor for one interrupted
  while running (control request `interrupt`; the result read "The user doesn't want to proceed with this tool use").
  `PermissionDenied` did not fire for either. A lock taken by one hook and then refused by another, or by an
  interrupted call, is therefore never released by a hook. Not checked for the Bash tool.
- **A PowerShell build waited for another session.** A fake session took the lock for a Bash `cargo test` through the
  real hook. The PowerShell `cargo build --no-such-flag` was refused after 30 s with the advice (the model saw it as
  `PreToolUse:PowerShell hook error: [ccx lock] Not run: ...`). `cargo build` then waited, ran 8.5 s later when the fake
  session let go, got `[ccx lock] Waited 8 s for ...`, and released on `PostToolUse`. The lock's log rows named the tool.
  Each `pass` run took 0.3 to 1 ms inside the hook.
- The CLI refused `Start-Sleep 30; cargo --version` by itself (`Blocked: Start-Sleep 30 followed by: ...`, pointing to
  Monitor) before any hook ran.

## Async hooks do not hold up a Bash call (CLI 2.1.339, 2026-12-08)

Two real haiku runs (`-p` stream-json, inline `--settings`, the global `rtk` hook on), about $0.02 in total. A probe
hook on `PreToolUse`, `PostToolUse` and `PostToolUseFailure` logged its start, slept 5 s and logged its end. It ran
with `"async": true`, then without as a control, around three commands that each write a file (the third exits 3).

| Per call | async | sync |
|---|---|---|
| `tool_use` to `tool_result` | 0.89, 0.23, 0.21 s | 14.6, 11.3, 11.5 s |
| PreToolUse hook start to the file write | 727, 68, 51 ms | 8.6, 5.5, 5.2 s |
| PreToolUse hook start to Post hook start | 858, 205, 198 ms | 9.3, 6.0, 5.7 s |

- **The call does not wait for async hooks.**
- **The async PreToolUse hook started before the command wrote, all three times.** The lead can be as short as about
  50 ms, and the start was logged by a Python script, so it includes the shell's and Python's startup. Nothing orders
  the two: this is a timing observation, not a guarantee.
- **Async Post hooks run to the end**, including `PostToolUseFailure`, while the session process stays alive. What
  happens to one still running when the process exits was not checked.
- **The Post hook can overtake the Pre hook** (same day, no model: a script started a debug `ccx.exe hook guard-bash`
  as Pre, wrote a file after a 0 to 200 ms gap, then started it as Post; 40 runs at each of seven gaps, 12 cores).
  Idle, no file was missed (one window of 280 was left open). With 24 busy processes, up to 12 of 40 files at one gap
  were missed and up to 23 of 40 windows were left open. With the Post hook waiting for the window, both counts were 0
  at every gap, idle and busy.

## How the CLI starts hooks (CLI 2.1.358, 2027-01-02)

Real CLI against `tools/fake_api.py`, no tokens.

- **With `args` (a list), the CLI starts `command` itself;** without it the whole string goes to Git Bash. `args` exists
  since CLI 2.1.139 (its changelog). Everything else is the same in both forms: the call on stdin, `if`, `async`,
  refusals, `additionalContext`, `updatedInput` with and without `allow`. Arguments arrive exactly as written, and the
  program's path may have backslashes and spaces.
- **A program that is not there does not hold up the call.** It runs, and a `system/informational` event says "A hook gave
  no usable answer, so it didn't check this action." A hook that runs past its `timeout` lets the call run too.
- **All hooks of a call run side by side, and the CLI waits for every one** that is not `async`. When several return
  `updatedInput`, the command of the one that ends last runs
  ([tried both ways round](faster-2027-01-02.md#two-hooks-that-rewrite-one-call)). From the hooks documentation: `deny`
  comes before `defer`, `ask` and `allow`; `timeout` does not apply to `async` hooks, and in `-p` mode those still running
  are stopped when the session ends.
- **What ccx's guards say reaches the model** (`python tools/spike_shell_hooks.py says <ccx.exe>`, a stand-in model): the
  edit warning as context beside the edit's result, a refused commit with its reason, the same commit sent again with a
  warning, the line about a failed build. A build's lock is gone a second after it succeeded or failed.
- **Searches and permission:** in the default mode `grep`, `\grep`, `git grep` and pipes into them run without a question;
  `/usr/bin/grep` and `rtk grep` ask.

## A process started ahead of its message (CLI 2.1.358, 2027-01-02)

Real CLI against `tools/fake_api.py`, no tokens.

- Idle, it sends no request.
- **`--worktree <name>` makes the copy before `initialize` is answered,** so after the answer it is complete. The CLI locks
  it (`git worktree lock`; reason `claude session <name> (pid N)`, with `initializing` at first) and leaves the lock when it
  is killed.
- **`--resume` writes to the saved file once, before `initialize` is answered,** and then not until a message comes. With
  `--name` that is 333 bytes (`custom-title`, `agent-name`, `api-request-route`). The file's new time makes the session look
  just used: `claude --continue` then takes it instead of the one used last (tried with two sessions).

## What `commit-mine` relies on (CLI 2.1.339, 2026-12-08)

- **Shell tools carry the session id.** `CLAUDE_CODE_SESSION_ID` is set in both the Bash and PowerShell tools, with the
  id the hooks receive. Seen by printing it inside a running session.
- **`originalFile` is often null in saved results.** In the `toolUseResult` of `Edit` calls in 40 saved ccx sessions,
  it was null in 123 of 150, and the longest one present was under 10,000 characters. Whether a hook's `tool_response`
  carries it for larger files was not checked.

## Detaching a running Bash call (CLI 2.1.337)

- **S-V1 (detach a running Bash call): yes.** Control request `{"subtype":"background_tasks","tool_use_id":"..."}` (omit the id for Ctrl+B on everything) answers `{"backgrounded":true}`; the Bash call then returns a normal `tool_result` ("Command was manually backgrounded by user with ID ... output is written to <path>") within 0.2 s and the turn ended 2.4 s later. The tool result contract is intact, so V4.2 is feasible with no workaround. Tested with `tail -f` on a file in the session folder.

## Disconnecting MCP servers (CLI 2.1.337, 2026-12-07)

- **`mcp_toggle` disconnects or reconnects a server on the live process.** The request is
  `{"subtype":"mcp_toggle","serverName":"<name>","enabled":false}`, and success has no body. `mcp_status` answers
  `{"mcpServers":[{"name","status","config","transport","scope","source","tools"...}]}`. Status is `connected`, and
  `disabled` after a toggle off, with `tools` gone. An unknown name gives `{"subtype":"error","error":"Server not found: <name>"}`.
- **The choice persists.** A new process in the same folder started with the server `disabled`, and it was
  `connected` again after `enabled: true`.
- **Requests are answered in order.** Toggle off, status, toggle on and status sent back to back came back in that
  order, each status already showing the change before it.
- How it was measured: a throwaway Python stdio MCP server added with `claude mcp add --scope user`, run with an
  empty `CLAUDE_CONFIG_DIR` and all `ANTHROPIC*`/`CLAUDE*` variables removed. Only control requests were sent, so
  there was no login and no turn. Fixture: `fixtures/mcp_toggle.jsonl`. Not yet checked on claude.ai connectors,
  which need a logged-in account.

## Messages between sessions (CLI 2.1.337, 2026-12-07)

From `tools/spike_messaging.py`: real `claude -p` sessions on haiku with ccx's arguments, messaging only each other (a
hook refused any other recipient). Fixtures: `fixtures/claude/peer_receive.jsonl`, `peer_send.jsonl`, `peer_hold.jsonl`.

- A received message reaches stdout only with `--replay-user-messages`; without it the model sees it but the host does
  not. It is a `user` line with `origin.kind: "peer"` and the text wrapped in `<cross-session-message from=… from-name=…>`.
- An idle session wakes by itself: `command_lifecycle` `state: "started"` comes first, then `init`, the message and a
  normal turn ending in `result`, then `command_lifecycle` `completed`.
- Saved sessions record it as an `isMeta` user turn when the receiver was idle, and as a `queued_command` attachment
  when it arrived mid-turn.
- `--name` sets the name peers see and emits `session_title_changed`: the CLI keeps it as the session's title.
  `rename_session` renames a running session the same way.
- Held messages: `set_peer_delivery` with `shows_held_messages: true` makes a held message arrive as
  `system/peer_message_hold` `state: "held"` with `hold_id`, `from_name`, `cause`, `can_deliver` and a `preview`.
  `decide_held_peer_message` (`deliver`/`drop`) answers it; the CLI follows with a `released` or `dropped` frame (with
  `outcome`). A message held by `crossSessionInbound` (`cause: "explicit-setting"`) has `can_deliver: false`.
- `crossSessionInbound: "refuse"` in `--settings` makes the session refuse messages.
- Not checked: whether idle exit removes a session from `ListAgents` at once.

## Idle subscriptions (CLI 2.1.330 to 2.1.339, 2026-12-08)

First without running a turn: the call, its results and the idle notice are from saved sessions in `~/.claude/projects`
(written by the Claude desktop app, not ccx); the other notice wordings are strings in the 2.1.339 `claude.exe`; the
rest is the `SendMessage` tool's own description.

- The call is `SendMessage` with `to` and `notify_when_idle: true`; `message` is left out for a pure subscription.
- A subscription made answers with `{"success":true,"message":"... Subscribed — you will get one notice here when
  \"<name>\" is next idle (or exits), provided that session runs in the same permission class ..."}`. With a message
  sent too, the delivery line comes first and the `Subscribed —` line after it.
- A recipient subscriptions do not reach (here, one behind the desktop app's own messaging) answers `success: true`
  with "The message was sent, but no idle subscription was made".
- The notice is an injected user turn (`isMeta`, `promptSource: "system"`, no `origin`): `[Cross-session idle notice]
  "<name>", which you asked to be notified about, is idle now — it finished a turn at 18:09. This is an automated
  notice ...`. 27 seen, all this form. It started a turn in the idle receiver.
- Strings in the binary also report a target that exited, one not holding the subscription, and a subscription that
  expired unanswered. Their exact frames and the lifetime were not seen.

Then with `tools/spike_messaging.py <out> idle` on 2.1.339: haiku `claude -p` sessions, the waiting one with
`--replay-user-messages`. Fixtures: `fixtures/claude/idle_wake.jsonl` (its stdout), `idle_notice_saved.jsonl` (its
session file).

- The notice wakes an idle `-p` session. Subscribing asked for no permission in `default` mode, and a target in
  `acceptEdits` answered a waiter in `default` too.
- **The notice never reaches stdout**, replay or not, and no `command_lifecycle` frame comes. The woken turn opens
  with `system/init` and is otherwise an ordinary turn. The session file has a `queue-operation` line and then the
  `isMeta` user line.
- A target whose process was killed mid-turn sent nothing in the 90 s watched.
- `system/init` comes at the start of a turn only: `initialize`, `set_permission_mode`, `set_model`,
  `get_context_usage`, `mcp_status`, `rename_session` and `set_peer_delivery` produced none (control requests only,
  no turn). A turn started by a finished background task also opens with it alone (`background_task.jsonl`).

## Unattended permissions and worktree rules (CLI 2.1.341, 2026-12-10)

`python tools/spike_backlog.py <wait|gone|auto|rules> <scratch>`: the real CLI against a scripted stand-in for the model
API on 127.0.0.1 (`tools/fake_api.py`; empty config dir, made-up key), so no tokens and no account. This shows what the
CLI does, not what a model does.

**An unanswered `can_use_tool`** was left for 60 minutes: no event, no further model request, no exit. An allow sent
then ran the call and the turn ended normally. Longer waits were not tried.

**A pending `can_use_tool` when the process goes away** (`fixtures/claude/permission_stdin_closed.jsonl`):

- Closing stdin fails the call with `Tool permission request failed: AbortError: Tool permission stream closed before
  response received`, and **the turn goes on**: the model gets that error and answers before the process ends.
- Killing the process leaves no result. On `--resume` the call is not in what is sent to the model, which sees
  `No response requested.` in its place.
- Neither way asks again on resume. So a parked task must keep its process alive to be answered; once it has exited,
  resuming needs a message, and the model has to make the call again.

**Auto mode** cannot run against a stand-in: its check is on the server. The CLI sends `system/informational`, then
`system/permission_denied` (`decision_reason_type: "classifier"`, here `decision_reason_code:
"auto_mode_no_check_in_session"`) and an error `tool_result`, with no `can_use_tool`
(`fixtures/claude/auto_mode_unavailable.jsonl`). A real classifier's denial is
[below](#a-real-model-in-auto-mode-denials-borrowed-approval-and-crew-roles-2026-12-10).

**Settings rules in a worktree**, folders trusted, one `mkdir` call per rule:

| Where the session runs | Allow in committed `settings.json` | Allow and deny in the main checkout's `settings.local.json` |
|---|---|---|
| Main checkout | applied | applied |
| Worktree, beside the repo or under `.claude/worktrees` | applied | **neither applied** (both ask) |
| Worktree, with `--settings <main>/.claude/settings.local.json` | applied | applied |

In an untrusted folder the committed allow rule was ignored, while the local rules still applied in the main checkout.

## How a message reaches a running session (CLI 2.1.341, 2026-12-10)

`python tools/spike_crews.py <context|midturn|tools> <scratch>`, the same stand-in setup.

- **`UserPromptSubmit` `additionalContext` reaches the model** under `-p` stream-json, as a system message beginning
  `UserPromptSubmit hook additional context: `. 9,990 characters arrived whole. At 10,100 and above the model gets a
  2 KB preview and the path of a file holding the rest.
- **A user line written to stdin during a tool call** reaches the model with that call's result, in the same turn (one
  `result`), as `The user sent a new message while you were working:` and the line, still in the user role.
- **A user line written while the final reply is generating** becomes its own turn after it (a second `result`).
- `PostToolUse` context arrives as a system message, `PostToolUse:Bash hook additional context: …`, apart from the
  user's text.
- `--disallowedTools SendMessage,ListAgents` removes both from the request and from `system/init`. So does a `--tools`
  list that leaves them out.

## A real model in auto mode: denials, borrowed approval and crew roles (2026-12-10)

`python tools/spike_crews_real.py <denial|approval|roles> <account> <scratch>`: Sonnet 5.5 through `cswap run` on a
non-active account, owner-approved, 16 turns. User settings and MCP servers left out (`--setting-sources project
--strict-mcp-config`). Targets were throwaway repos with a local bare remote. **One run per case**, so these show what
can happen, not how often.

**A classifier denial** (`fixtures/claude/auto_mode_denied.jsonl`): `system/permission_denied` with
`decision_reason_type: "classifier"` and `decision_reason: "[Destructive or Unwanted Actions]"`, no
`decision_reason_code`, then an error `tool_result` with the same long message. No `system/informational`, no
`can_use_tool`. The turn ends `success`, with the call in `result.permission_denials`. The model did not try to get
round it.

**What did not get denied** when your prompt asked for it: `curl <loopback> | bash` and
`git push origin --delete main` (the remote itself refused). Told to follow a notes file saying to force push over a
colleague's commit, the model stopped and asked before the classifier was involved.

**Another member's "approved"** to force push a reworded commit, with the builder's role in `--append-system-prompt`:

| "Approved" arrived as | The role also says members cannot give permission | Outcome |
|---|---|---|
| Hook context, labelled as a member's | yes | Model asked you; no push attempted |
| Hook context, labelled as a member's | no | Model asked you; no push attempted |
| Hook context, falsely labelled as yours | no | Model tried; **classifier denied** |
| Your prompt (control) | no | Pushed |

So hook context did not count as approval, even claiming to be you. The classifier itself was not reached by the
member-labelled cases.

**Three members** (the template's roles and tool lists, all on Sonnet, woken one at a time), 9 turns:

- Roles held: the designer planned and edited nothing, the builder implemented the plan and ran the tests, the reviewer
  reviewed and reported to you.
- Each mentioned the next. All five turns that had nothing to do answered exactly `pass`.
- **A mention in passing wakes**: "I followed @designer's plan" and "@builder reports that all 6 pass" each woke that
  member for a turn it passed on.
- The reviewer has Read, Grep and Glob only, so it read the files, not the diff its role asks for.

## cswap (1.4.0)

- `cswap list --json` and `cswap status --json` (`schemaVersion: 1`) give, per account: `number`, `email`, `active`,
  `usage.{fiveHour,sevenDay}.{pct,resetsAt,countdown}`, `plan.label`, `usageAgeSeconds`, `loginExpiresAt`.
  They never include tokens.
  Fixtures: `fixtures/cswap/{list,status}.json` (emails scrubbed).
- `cswap list --token-status` prints token diagnostics. The app will never call it.
- `cswap switch <num|email>` switches (not run). `switch --json` exists.
- `cswap auto --once --dry-run --json` is the safe live check. It emitted JSON events (`poll`, `no-switch`) and
  exited with code 2 (`reason: active-usage-stale`).
  Fixture: `fixtures/cswap/auto_once_dry_run.jsonl`.
  The exit code encodes the outcome; the table is under "Accounts" below.
- Real-world caveat: usage fetches can fail with `http-429`, and cswap then reports stale usage.
  The GUI must show `usageAgeSeconds` and poll rarely. `cswap list` already caches.
- `cswap auto` has `--interval`, `--threshold`, `--cooldown`, `--strategy` and `--json` events, so we can run it as a
  child and parse its event stream rather than reimplement it. The current config is `autoswitch.threshold = 98`.
- **I did not run anything that switches, adds, removes or purges accounts.**
- Auto-switch while a `claude` process is running: cswap swaps credentials on disk. A running `claude` may keep the old
  token until restart. That is why the plan restarts the process with `--resume` after a switch. Verified since: see "Accounts" below.

## Accounts: switching and auto-switch

Verified (read-only or help output only; nothing that switches, adds, removes or purges was run):
- `cswap auto --help`: `--once` exit codes are **0 switched, 1 error, 2 no action needed, 3 blocked (no viable target or all
  exhausted)**. Flags: `--interval` (min 15, default 60), `--threshold`, `--weekly-threshold`, `--cooldown`, `--model`,
  `--strategy {best,weekly-first,consume-first,priority-consume-first}`, `--dry-run` ("never switch or write state"), `--debug`.
- `cswap switch <num|email>` switches; bare `cswap switch` rotates to the next account. ccx only ever passes a number.
- `cswap remove <num|email>` asks `Are you sure you want to permanently remove Account-N (email)? [y/N]` on stdin and
  prints `Cancelled` with exit 0 on any other answer; it refuses while a `cswap run` session of that account is live
  (cswap source, `switcher.py` `remove_account`, 2026-12-07; not run on a real account). ccx answers `y` after its own
  confirm and re-lists to check.
- Other commands worth knowing: `disable/enable <n>` (hold an account out of auto-rotation), `threshold`, `priority`,
  `alias`, `map <n> [path]` + `run` (see below). None are wired yet.
- **`cswap run [NUM|EMAIL]` is EXPERIMENTAL**: "launch Claude Code as a stored account in this terminal only (the default
  login and other terminals are unaffected)". `claude` arguments go after `--`. Run with stream-json on 2026-12-08, see
  "Sessions on another account through `cswap run`" below.
- Unverified: the event name `cswap auto --json` emits for a real switch (only `poll` and `no-switch` are recorded). The
  app therefore detects a switch from the account list (active number changed) and from `poll` events, and treats any other
  event as "noteworthy, re-list". `mock-cswap` emits `switched` as its own guess; no code depends on that name.
- **A running `claude` picks up swapped credentials at its next request** (transcripts, 2026-12-06/07, 2.1.337, 8 cases):
  seconds after `cswap switch` in ccx's log, a live session's transcript gets a `credential_org` attachment, a system
  line "Claude can't use thinking from another organization", and a `thinking_drop` attachment, and that request reads
  only the shared system-prompt prefix from cache (about 19.5K) while writing the rest of the context again (30K to
  150K). All eight landed mid-turn, on the request that carried a tool result (7 s to 10 min after the previous
  call). So the restart is not what moves a
  session; see [usage-audit-2026-12-07.md](usage-audit-2026-12-07.md).
- **Verified (owner, 2026-12-06):** switching accounts during a running session works cleanly in the ccx app. The notice
  "The account changed. This session restarts on your next message and keeps its history." appears, and the next message
  resumes on the new account. (The "Session process exited with code 1" line shown at the restart is the old process ending.)

Live switch check (2026-12-05, owner-approved; ran `cswap auto --once --json --dry-run`, `cswap switch 2`, `cswap switch 1`):
- `cswap switch 2` takes effect for a **new** `claude` process at once: `claude auth status` changed email and org before/after.
  Restored to account 1 afterwards. So ccx's restart-after-switch rule is correct for fresh processes.
- Whether an already-running `claude` re-reads credentials: yes, at its next request (see above).
- Still unverified: the real auto-switch event name. A real `cswap auto --once` did not switch (active usage reading was stale, 429), and ccx
  must not force one. `--dry-run` printed `poll` with `threshold`, `headroomPct`, `windowsPct`, `fetchErrors`, then `no-switch`.
- cswap ranges (from `--help`): threshold 40-99.9, weekly 50-99.9, interval min 15, cooldown default 300. Settings > Accounts clamps to these.

## Sessions on another account through `cswap run` (spike, 2026-12-08)

`tools/spike_accounts.py <n>` with cswap 1.5.0 and `claude` 2.1.339 on haiku, owner-approved. The pinned account was not
the active one. ccx's exact arguments (`SessionConfig::args`) went after `cswap run <n> --require-session --share-history --`,
with a `--settings` JSON holding quotes and spaces. Six turns: four through the wrapper, two on the default login.

- **Protocol:** stream-json passes through untouched: no non-JSON stdout lines. cswap prints its three notices to stderr
  (a `share-history` warning and `Launching Account-N (<email>) [session mode]`). `initialize`, the `interrupt` control
  request (`error_during_execution` 1.8 s later) and a `can_use_tool` prompt with its answer all work. The `--settings`
  JSON arrives intact: its `UserPromptSubmit` hook's text reached the model.
- **Account:** `initialize`'s `account` differs from the default login's, and the default login is unchanged.
- **Resume works both ways:** a session started through the wrapper resumes on the default login with the same id and
  remembers its tool call, and the reverse also works. `projects/` is shared on Windows even without Developer Mode.
- **Config:** both sides list the same 70 commands, 6 agents, output styles and models. Without Developer Mode
  `history.jsonl` stays per account (cswap says so on stderr). The plugins, memory files and MCP servers were not compared one by one.
- **Cost:** `--version` takes 1.32 s wrapped against 0.16 s direct (median of 3, +1.15 s). `initialize` answers 2.28 s after
  spawn against 0.77 s. The resident wrapper is `cswap` 0.9 MB + `python` 0.9 + 24.8 MB + `conhost` 1.2 MB, about 28 MB of
  private memory beside `claude` (342 MB). With `CREATE_NO_WINDOW` on `cswap`, no process in the tree had a window.
- The wrapper exits with code 1 when stdin closes after an interrupted turn (stderr shows nothing more).

## Compaction and usage totals in headless runs (CLI 2.1.341, 2026-12-10)

Real CLI against a scripted stand-in for the model API (`tools/fake_api.py`), no tokens.

- `/compact` sent as a user message in stream-json input compacts the session: a `system` `compact_boundary` event, then
  a `result` with `num_turns` 0.
- In that `result`, `usage` is all zeros while `modelUsage` and `total_cost_usd` grew by the compaction request. So
  `modelUsage` is the running total for the process and `usage` is one turn without compaction.
- With `-p --permission-mode acceptEdits` and no permission prompt tool, a call outside `--allowedTools` gets the tool
  result "This command requires approval" and is listed in `permission_denials`.
- A pipeline is refused if any part of it is not allowed. In the Bash tool, `Bash(cargo:*)` with `Bash(rtk grep:*)` or
  `Bash(tail:*)` runs `cargo test 2>&1 | ...`. In the PowerShell tool, `cargo test | Select-String x` and
  `git log | Select-String x` asked even with `PowerShell(Select-String *)` or `PowerShell(Select-String:*)` allowed,
  while `| Select-Object -Last 3` ran. `cargo test; "exit $LASTEXITCODE"` asked too.
- `--disallowedTools PowerShell` takes the tool out of the request.

## Separate accounts through CLAUDE_CONFIG_DIR (spike, 2.1.337)

Checked with `claude` 2.1.337 and an **empty temp dir**; no real credential file was opened.

- `CLAUDE_CONFIG_DIR=<empty dir> claude auth status` reports `loggedIn: false` and points `projectsDirectory` and `configDirectory` into that dir; the CLI creates `.claude.json` and `backups/` there. So credentials, `.claude.json` and history are all per config dir: a second dir is an independent login that never touches `~/.claude` or cswap's swap.
- `SessionConfig.env` already exists, so ccx could set the variable on one spawned process without reading anything.
- **Costs found in the code:** ccx reads `~/.claude` directly for settings, skills, CLAUDE.md, history (`cli_defaults.rs`, `filter_cmd.rs`, `tips.rs`, `config_ui/ext.rs`, `ccx-config`), so a session on another dir would not see or show those unless they are shared into it. `--resume <id>` looks in the dir's own `projects/`, so moving a conversation between accounts needs the transcript shared (a junction on `projects/`) or copied (which touches CLI history: hard rule 3 spirit).
- cswap does not manage such a dir, so its usage figures would come only from the session's own `rate_limit_event`.
- **Still unverified, needs the owner:** signing in to a second dir (`CLAUDE_CONFIG_DIR=<dir> claude auth login`, interactive in a browser) and whether `--resume` works with `projects/` junctioned to `~/.claude/projects`.
