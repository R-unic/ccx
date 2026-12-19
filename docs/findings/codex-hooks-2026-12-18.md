# Codex hooks: per-process registration (2026-12-18)

How obtained: `codex-cli 0.179.0`, `codex app-server generate-json-schema`, and one no-turn run (`initialize`, then
`hooks/list`) against an empty `CODEX_HOME`, so no login and no model call were involved.

- Hooks are a stable feature (`codex features list`: `hooks stable true`). Events: `preModelRequest`,
  `postModelRequest`, `preToolUse`, `permissionRequest`, `postToolUse`, `preCompact`, `postCompact`, `sessionStart`,
  `sessionEnd`, `userPromptSubmit`, `subagentStart`, `subagentStop`, `stop`, `interrupt`. Handlers: `command`,
  `mcp_tool`, `prompt`, `agent`. A command handler has `command`, `commandWindows`, `async`, `timeoutSec`, `onFailure`
  (`continue` or `block`), `statusMessage`; a matcher group has `matcher` and `hooks`.
- **A host can register hooks for one process** with `codex -c 'hooks.PreToolUse=[{matcher="Bash",hooks=[{type="command",command="echo hi",async=false}]}]' app-server`.
  `hooks/list` then reports it with `source: "sessionFlags"`, `enabled: true`, `timeoutSec: 600` (default) and a
  `currentHash`. Nothing is written to `config.toml`.
- It reports **`trustStatus: "untrusted"`** for that hook. Whether an untrusted session-flag hook actually runs, what
  JSON it gets on stdin (and whether it matches Claude's `tool_input` shape) and how it answers (block, rewrite,
  add context) were **not** tested: that needs a real turn on the ChatGPT login.
- `hook/started` and `hook/completed` notifications carry a `HookRunSummary` (`eventName`, `status`: running,
  completed, failed, blocked, stopped; `entries` of kind warning, stop, feedback, context, error).

## Live turns (same day, ChatGPT login, model `gpt-6-luna`, `approvalPolicy never`, read-only sandbox, one `echo hello` task)

Three turns: the first failed at once (`gpt-6.1-sol` is not supported on a ChatGPT account, so no hook could run), the
second and third ran the command.

- **An untrusted session-flag hook does not run.** Turn 2 ran `echo hello` with no `hook/started` and no hook output.
- **Trusting it per process works:** `-c 'hooks.state={"<key>"={trusted_hash="<currentHash>"}}'`, where `<key>` and
  `currentHash` come from `hooks/list` (key `C:\<session-flags>\config.toml:pre_tool_use:0:0`, backslashes doubled in
  the TOML string). `hooks/list` then says `trusted`. The hash depends on the hook definition, so a host needs one
  `hooks/list` round trip (a no-turn run, as in the spike) before it can launch with trust. The hash algorithm was not
  derived.
- **With trust, turn 3 fired the hook**: `hook/started` and `hook/completed` (`eventName: preToolUse`) around the command.
- **The payload on stdin is Claude's shape**: `{"session_id","turn_id","transcript_path","cwd","hook_event_name":"PreToolUse","model","permission_mode","tool_name":"Bash","tool_input":{"command":"echo hello"},"tool_use_id"}`.
  The shell tool is named `Bash`, so a matcher and a hook command written for Claude's `Bash` see the same fields.
  `permission_mode` read `bypassPermissions` for `approvalPolicy never` (not a Claude mode name).
- Not tested: a hook that blocks or rewrites, `PostToolUse`, `async` hooks, the reply format the hook must print.
- Side finding: this account's `account/rateLimits/updated` carried only `primary` with `windowDurationMins: 43200`
  (30 days, `usedPercent 2`) and `secondary: null`. The windows are not "5h and weekly", so the usage meter must read
  `windowDurationMins`.

## Reply formats (same day, `tools/spike_codex_hooks.py`, 3 turns, model `gpt-6-luna`, `approvalPolicy never`, read-only sandbox)

A no-turn `hooks/list` first gave the key and `currentHash`; a second process launched with `hooks.state` trusting that
hash, then three turns each ran `echo <WORD>` and the hook picked its reply from the word. All three of Claude's reply
shapes work unchanged:

- **JSON deny** on stdout, `{"hookSpecificOutput":{"hookEventName":"PreToolUse","permissionDecision":"deny","permissionDecisionReason":"..."}}`:
  the command did not run, `hook/completed` had `status: "blocked"` and a `feedback` entry holding the reason, and the model
  saw and repeated the reason.
- **Rewrite plus context**, `permissionDecision: "allow"` with `updatedInput: {"command": "..."}` and `additionalContext`:
  the shell ran the rewritten command (output `rewritten-by-hook`; Codex wraps it as `powershell.exe -Command '...'`),
  `hook/completed` had `status: "completed"` and a `context` entry, and the model knew its command was rewritten.
- **Exit code 2 with a message on stderr**: blocked (`status: "blocked"`, `feedback` entry holding the stderr text); the
  model saw the message.
- A hook run took 0.4 to 1 s for a small `python -I` script (5 s once), so a guard hook pays process start per command.
- The `hooks/list` result is `result.data[].hooks[]` with `source: "sessionFlags"`, `key`, `currentHash`, `trustStatus`.

## Why none of ccx's current hooks can go onto Codex as they are (checked by reading the code, plus one local PowerShell run)

- The output filter (`filter_cmd.rs`) rewrites a command to `'<ccx.exe>' filter -- <cmd>`, written for Claude's Bash tool.
  Codex runs the hook's command through `powershell.exe -Command`, where a leading quoted string is text, not a call:
  `powershell -NoProfile -Command "'C:/Windows/System32/whoami.exe' /all"` fails to parse. Wiring it unchanged would
  break every Codex shell command. It needs a PowerShell form (`& '<exe>' filter -- ...`) first.
- The filter also decides "already allowed" from Claude's permission files and answers `permissionDecision: allow`;
  for Codex the allow rules would have to come from Codex's own approval policy.
- The conflict guard, build lock and bulk-output hooks select calls with Claude's `if` rules and edit tool names, and
  the guard-bash and ledger hooks are `async`. Codex rejects `if` (see below), accepts `async`, and names its file-edit
  tool `apply_patch`, so those hooks need Codex-specific groups and parsing.
- A launch also needs the trust hash: a no-turn `hooks/list` round trip per distinct hook definition (about one
  process start), to be cached per definition and Codex version.

## `if`, `async`, tool names (same day, `tools/spike_codex_hooks2.py`, 2 turns, `gpt-6-luna`, `on-request`, workspace-write)

- **`if` is not a Codex hook field.** `-c 'hooks.PreToolUse=[{...,if="Bash(echo IFHIT*)"}]'` makes `codex app-server` exit at
  once with `unknown configuration field hooks.PreToolUse.hooks.if` (no turn needed to see it). So a Claude hook group
  carrying `if` must never be passed to Codex: the whole process fails to start. Selection by command has to be done
  inside the hook command (read `tool_input.command` from stdin and exit 0 with no output to leave a call alone).
- **`async=true` is accepted and the hook runs** (a `PostToolUse` async hook logged both Bash calls, a few seconds after
  the call), but no `hook/completed` notification was seen for it.
- **A group with no `matcher` runs for every tool.** The shell tool is `Bash` (`tool_input.command`, the raw command
  before Codex wraps it in `powershell.exe -Command`); a file edit is **`apply_patch`**, with `tool_input.command` holding
  the whole patch text (`*** Begin Patch` / `*** Add File: hello.txt` / `+hi`). There is no `file_path` field, so the
  conflict guard must parse paths out of the patch.
- A hook with no output and exit 0 leaves the call alone (`hook/completed` status `completed`, no entries).

## Hook shell, timeout key and the wired filter (same day, `tools/spike_codex_hooks3.py`, 1 turn, `gpt-6-luna`, `untrusted`, workspace-write; plus no-turn runs)

- **A hook command runs in Windows PowerShell 5.1.** A probe `echo shell=$PSVersionTable.PSVersion.Major` expanded the
  variable. `"C:/x/ccx.exe" hook pre-tool --codex` (a leading quoted string) **failed** (`hook exited with code 1`, a
  parse error); `& "C:/x/ccx.exe" hook pre-tool --codex` **completed** and its reply took effect: Codex ran
  `powershell.exe -Command "& 'D:/ccx-target/debug/ccx.exe' filter -- git status"`.
- The rewrite with `permissionDecision: allow` did **not** skip Codex's own approval: under `untrusted` the rewritten
  command still came as `item/commandExecution/requestApproval`, so the hook cannot widen what runs unasked.
- **The timeout key in `-c hooks...` is `timeout` (seconds).** `timeoutSec` (the app-server schema name) and
  `timeout_sec` make `codex app-server` exit with `unknown configuration field` (checked without a turn).
- `ccx_session::codex_hooks::trust_state` (a no-turn `hooks/list` run of the same overrides, then `hooks.state`) works
  against the real `codex`: `cargo test -p ccx-session codex_hooks -- --ignored` (about 1 to 3 s, no login needed).
- An earlier `cargo nextest ... --run-ignored all -E 'test(codex)'` by mistake also ran the opt-in `real_codex` tests
  (about nine real turns on the same login; the interrupt check of the approvals test failed at `real_codex.rs:181`,
  not investigated).

Consequence: the guards can be carried by `-c hooks.*` plus `hooks.state` on the spawn line, with the same payload
fields. What is left is wiring ccx's guard commands into the Codex spawn (with the no-turn `hooks/list` round trip for the hash)
and a guard run end to end.
