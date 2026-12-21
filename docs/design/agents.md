# Agents (M15, foundation built)

ccx drives one coding agent per session. `Claude` (the `claude` CLI) is the original. `Codex` (OpenAI's CLI, signed in with a
ChatGPT account, shown as "ChatGPT") has a driver in `Session` but no way to pick it in the app yet: see
[roadmap/agents.md](../roadmap/agents.md). What the protocol offers is in
[findings/codex-protocol.md](../findings/codex-protocol.md).

## What exists

- **`ccx_session::Agent`** (`agent.rs`): `Claude` | `Codex`, with `name()` (what replies are attributed to: "Claude",
  "ChatGPT"), `product()` ("Claude Code", "Codex"), `cli()` (`claude`, `codex`), `key()` (the settings value) and
  `capabilities()`.
- **`Capabilities`**: `driver`, `hooks`, `native_messaging`, `cswap_accounts`, `permission_prompts`, `resume_at`,
  `cli_worktree`, `remote_control`. A feature whose flag is off for an agent is to be hidden or disabled for its
  sessions rather than fail when used. Today only the flags themselves exist; nothing reads them but `driver`.
- **`SessionConfig::agent`** (default `Claude`). `Session::start` returns an `Unsupported` error for an agent without a
  driver, so an agent can never be spawned with another agent's flags (`args()` is `app-server` for Codex).
- **Setting `agent`** (`"claude"` or `"codex"`, default `claude`): the agent new sessions use. It decides what is
  spawned, so a hand or Claude edit while ccx runs is refused like `env` (see `refuse_gated`) and it is read at startup.
  Settings > Code > "Coding agent" sets it (`ChatView::set_agent`). Each session (`LiveSession::agent`) takes the agent
  active when it is created and keeps it; a blank session on screen follows a change (its warmed-up process is dropped).
  Codex sessions run `codex` from PATH (the mock stands in under `--mock`), ignore the Claude model list and effort
  (their own effort levels are under *ChatGPT effort* below), and show the Remote Control switch dimmed (`Capabilities::remote_control`). Sidebar live rows carry a generic mark
  (diamond Claude, triangle ChatGPT; tooltip `Agent::name()`) once the first-run picks name both agents or a live row
  is not Claude's (`show_agent_marks`).
- **ChatGPT models.** Opening the model list reads `model/list` once on a worker thread (`codex_history::list_models`) and shows one row per model the login can use under *GPT*; picking one runs Codex on it (`ChatView::codex_model`, kept for the app run; a started thread keeps its model, so a new pick after the first message opens a new session). With no pick, a Codex session asks `model/list` itself before `thread/start` and uses the login's default: without it Codex takes the model named in the user's own `config.toml`, which a ChatGPT login may not be allowed to use. Stopping a warm process on purpose (changing agent) no longer reports its exit as "Session process exited with code 1". **ChatGPT effort.** In a Codex session the effort chip lists the levels the session's model reports in `model/list` (`supportedReasoningEfforts`, e.g. low / medium / high / xhigh, with Codex's descriptions), and *Auto* shows the model's `defaultReasoningEffort`; Claude's levels, the `CLAUDE_CODE_EFFORT_LEVEL` note and Ultracode are not shown. The pick (`ChatView::codex_effort`, kept for the app run, separate from the saved Claude effort) goes out as `effort` on every `turn/start`, and only while the current model lists it, so a level of another model or Claude's `max` is never sent.
- **Picking in the session.** The model list's "ChatGPT (Codex)" row sets the agent like the setting does (same rules: a
  blank session follows, a started one keeps its own); picking a Claude or local model while ChatGPT is the default goes
  back to Claude. Reply bylines read `Agent::name()` with a generic glyph (sparkle Claude, triangle ChatGPT). The agent of
  a live session is saved in `state.json` (`agents`, session id -> key, only non-Claude; none means Claude), so recent rows
  get the same mark. Capability gates in use: `cswap_accounts` hides the account chip, `resume_at` hides Edit and Rewind
  and makes them no-ops, `remote_control` dims the Remote Control switch.
- **Wording.** Settings text that is about the agent in general uses the tokens `{agent}`, `{product}` and `{cli}`,
  expanded by `ccx_session::agent::expand` for the active agent when a row, heading or search is rendered
  (`settings_view.rs`). Text about a thing only Claude has stays literal: `CLAUDE.md`, `~/.claude/...`, the claude.ai
  connectors, `cswap`, and the legal notice (which now also names OpenAI's trademarks).

## Model list and local models (built 2026-12-18)

- **Picker.** The composer's model list is grouped: *Claude* (the fixed list), *GPT* (one disabled row: the Codex driver does
  not exist yet) and *Local*. *Local* lists only what Ollama has installed (`GET /api/tags`, embedding models left out). It is
  asked on a worker thread (the window never waits on it) while the list is open, every 2 s until it closes
  (`local_models.rs`, `chips.rs`). If nothing answers and `ollama` is installed, ccx starts a hidden `ollama serve` once
  (local address only; it keeps running after ccx exits). Not installed shows that; an empty install shows how to pull one.
- **Id.** A local pick is stored as `ollama:<name>` in `model` (settings and per-session). `--model` gets the bare name.
- **Spawn.** Route A of [roadmap/agents.md](../roadmap/agents.md): the same `claude` driver with `ANTHROPIC_BASE_URL` (Ollama's
  address, `OLLAMA_HOST` honoured), `ANTHROPIC_AUTH_TOKEN=ollama` and `CLAUDE_CONFIG_DIR=%APPDATA%\ccx\ollama-config`, set last
  so settings cannot override them. Stored accounts are never touched, no `cswap` pin, no ledger line. Changing to or from a
  local model restarts the process (the address is spawn-time).
- **Known limit.** The spike found the two installed 9B tool models fail with `System message must be at the beginning`
  ([findings](../findings/m15-spikes-2026-12-18.md)). They are listed because they are installed; the first send may fail
  that way. Not fixed yet.
- **First run.** Until answered or skipped (`onboarded` in settings; a settings file from before it counts as answered), the
  start screen shows a card: which of Claude Code, ChatGPT (Codex) and local models you use, whether each CLI is installed and
  signed in (`claude auth status`, `codex login status`; only the yes/no is read), and a Sign in button that runs the CLI's own
  `claude auth login` / `codex login` hidden and opens the printed URL. More accounts are added later through cswap.

## Codex protocol layer (built 2026-12-18)

`ccx_proto::codex` is pure (no process, no I/O) and tested by replaying `fixtures/codex/session.jsonl`.

- **In.** `Translator::feed(line)` turns one `codex app-server` line into the same `Parsed` events the Claude stream makes, so the
  existing `Transcript` reducer can take them unchanged: `agentMessage` streams as a text block, `reasoning` as thinking,
  `commandExecution` as a `Bash` tool (input at start, output and exit code as the result), `fileChange` as `Edit`,
  `mcpToolCall` as `mcp__<server>__<tool>`, approval server requests as `can_use_tool` control requests (the raw
  `availableDecisions` ride in `permission_suggestions`), `turn/completed` as a `result` (`success`, `interrupted`, `error_*`)
  and `account/rateLimits/updated` as a rate-limit event with `primary`/`secondary` windows. Every `turn/start` carries
  `summary: "auto"`, since Codex sends no reasoning summaries otherwise (`gpt-6-luna` sends none even then, see
  [findings](../findings/codex-reasoning-summary-2026-12-20.md)); `thread/start` and `thread/resume` carry ccx's guidance
  (efficiency guide, terse mode, your own system prompt; not the Claude-only rtk paragraph) as `developerInstructions`; an item that finishes with no start or no delta
  (a reasoning summary, a reply, a tool call) is shown whole from its `item/completed`, and `thread/name/updated` becomes
  the session title. Codex never sends that for a plain session (see
  [findings](../findings/codex-title-progress-2026-12-20.md)), so on the first message ccx takes the first sentence of
  the prompt (about 60 characters, cut at a word), shows it as the title and saves it with `thread/name/set`. Responses to our requests come
  back as `Inbound::response` with their id.
- **Tokens.** A turn's usage is the change in `tokenUsage.total` since `turn/started`. Codex counts cached tokens inside
  `inputTokens`; the result splits them out (`cache_read_tokens`) like Claude's, so the ledger reads both alike.
- **Out.** `codex::out` builds `initialize`, `initialized`, `thread/start`, `thread/resume`, `turn/start`, `turn/steer`,
  `turn/interrupt`, `account/rateLimits/read` and approval replies (`decision`: allow is `accept`/`acceptForSession`, deny
  prefers `decline` then `cancel`, from what the request offers).
- **Not done.** No recorded fixture has a file change yet; the shape comes from Codex's generated schema, so the card input is
  checked against a mock only.

## Codex driver in `Session` (built 2026-12-18)

`SessionConfig::agent = Codex` makes `Session::start` spawn `<program> app-server` (hidden, Job Object, same as Claude) and run
the protocol layer on the reader thread. Tested end to end against `mock-claude app-server` (`session_mock.rs`, `codex_*`) and, once on
2026-12-18, against the real `codex` 0.179.0 on the ChatGPT login: two turns on `gpt-6-luna`, the second in a new process
through `thread/resume`, answered correctly (`tests/real_codex.rs`, opt-in). Approval allow and deny, interrupt and a live mode
change were also run live ([findings](../findings/codex-live-approvals-2026-12-18.md)): a deny ends the turn as interrupted, and
the first sandboxed command can take about a minute. a `fileChange` item and an image turn ran live on 2026-12-19, see
[findings](../findings/codex-live-patch-image-2026-12-19.md).

- **Handshake.** `initialize` is written at start; its answer triggers `initialized` and `thread/start` (or `thread/resume` when
  `resume` holds a thread id). A text sent earlier waits in a queue and goes out as a `turn/start` when the thread answers. A
  failed request shows as `error: <message>` and frees the composer.
- **Policy.** The permission mode picks `(approvalPolicy, sandbox)` (`SessionConfig::codex_policy`): Default `untrusted` +
  `workspace-write`, Accept edits and Auto `on-request` + `workspace-write`, Plan `untrusted` + `read-only`. Never `never` or
  `danger-full-access`. The picker (and Shift+Tab) offers Codex three modes in its own terms, `PermissionMode::modes_for`:
  "Ask before running", "Workspace write" and "Read-only", each with a hint on what the sandbox and approval policy do.
  Auto has no Codex counterpart, so it is not listed and a remembered Auto shows as Workspace write.
- **Turns.** `send_user_text` starts a turn, `interrupt` sends `turn/interrupt` for the current turn (nothing when none is
  running), `busy` clears on `turn/completed`. The ledger gets one `Turn` line per turn from the change in token totals.
- **Approvals.** `allow_tool`, `allow_tool_for_session` and `deny_tool` answer the request with `accept`, `acceptForSession` or
  `decline`/`cancel`, chosen from that request's `availableDecisions`.
- **Images.** Pasted images go in front of the text as `{"type":"image","url":"data:<type>;base64,..."}` (shape from
  `codex app-server generate-json-schema`; not yet sent to the real `codex`).
- **Live mode changes.** `set_permission_mode` remembers the new `(approvalPolicy, sandboxPolicy)`; the next `turn/start`
  carries it once (`turn/start` overrides apply to that turn and later ones). Plan maps to `readOnly`, the rest to `workspaceWrite`.
- **File changes.** `fileChange` items are `Edit` cards: `file_path` is the first change's `path`, `changes` holds the real
  `[{path, kind: {type: add|delete|update, move_path}, diff}]` list (schema `FileUpdateChange`). The approval request
  names only `itemId`, so the translator keeps each item's input from `item/started` and fills the permission card from it.
- **Dropped for Codex.** The Claude control lines (context usage, MCP status, model switches, held-message calls,
  Remote Control) are not written; a cswap pin is ignored; `detach` returns `None`, so a
  rebuild restarts a Codex session instead of handing its process over.
- **Not wired yet.** The saved-session list does not record an agent (recent rows get no mark), and the transcript
  wording, history and the rest are steps 4 to 9 of [roadmap/agents.md](../roadmap/agents.md).

## Saved ChatGPT threads (built 2026-12-18, checked against the mock only)

- **Listing.** `ccx_session::codex_history::list_threads` starts a short-lived hidden `codex app-server`, runs `initialize`
  and one `thread/list` (filtered to the folder, newest first, sub-agent threads left out) and ends the process; it runs on
  the same worker thread as the Claude history scan. It runs only when ChatGPT is the chosen agent or a recorded session
  used it, so a Claude-only user never starts `codex` for it. Nothing reads `~/.codex`.
- **Rows.** Each thread becomes a `SessionInfo` whose `path` is `codex-thread:<id>` (no file), merged into the folder's
  list by recency, archived last, and recorded as a `codex` session in `state.json` so it gets the agent mark. Archive,
  pin-less ordering and rename work as for any row.
- **Opening.** `thread/read` (with turns) on a worker thread fills the transcript: user text, assistant text, reasoning
  summaries and tool cards (`ccx_proto::codex::thread_entries`). The session is a Codex one whatever agent new sessions
  use, and the next message resumes the thread. Opening a saved Claude session likewise forces Claude.
- **Global search (built 2026-12-20, unit tests only).** The Ctrl+Shift+F overlay appends ChatGPT threads whose title
  matches, from one `thread/list` with `searchTerm`, after the indexed Claude hits (only when ChatGPT is in use and the
  query is plain words: any `tool:`/`file:`/`env:`... filter skips it). A hit opens the thread like a sidebar row; it has
  no message to scroll to. Message text of ChatGPT threads is still not searched.
- **Not done.** Search does not index Codex threads, `thread/list` is not paged beyond 30, the live process does not update
  an open thread that another app writes, and no real `codex` run has exercised `thread/list` (the list shape follows the
  generated schema; `thread/read` follows `fixtures/codex/session.jsonl`).

## Instruction-file counterparts (built 2026-12-18)
Before a Codex session starts, `ccx_session::instructions::ensure_counterparts` looks at the session folder and at `~/.codex`:
where `CLAUDE.md` (or `.claude/CLAUDE.md`, `~/.claude/CLAUDE.md`) exists and there is no `AGENTS.md` or `AGENTS.override.md`, it
writes `AGENTS.md` from it, with `@path` import lines inlined (Codex does not follow imports) and a header comment saying where
it came from. It never touches an existing file, and the user-level copy is made only when `~/.codex` already exists. The
reverse runs before Claude sessions: a folder with only `AGENTS.md` gets a `CLAUDE.md` containing `@AGENTS.md`, and
`~/.claude/CLAUDE.md` is made as an import of `~/.codex/AGENTS.md` when `~/.claude` exists and has none.

## Messages between sessions of any agent (built 2026-12-18)

Claude's own `SendMessage` reaches only Claude sessions, and Codex has none. ccx adds a broker so any two live sessions can
message each other (`ccx_session::broker`, wired in `chat/peers_broker.rs`; tool server in `peers_mcp.rs`).

- **Tools.** `ccx.exe mcp peers` is a hidden stdio MCP server (`ccx-peers`) with `list_sessions` and
  `send_message(to, text, notify_when_idle?)`. It holds no state: each call goes over loopback TCP to the running ccx with
  the secret `<app token>.<session uid>`, so a call is attributed to the session whose process made it. Both tools go through the
  agent's normal permission card. The tool definitions are 703 characters (about 175 tokens, estimated), paid on every request of
  a session that has them.
- **Who gets them.** With `session_messaging` on: every ChatGPT session, and a Claude session only when ChatGPT is the chosen agent
  or a ChatGPT session is live (a Claude-only user pays nothing, and Claude keeps its own `SendMessage` for Claude to Claude).
  Claude gets them in its inline `--mcp-config`, merged with the terminal tools; Codex as `-c mcp_servers.ccx-peers={...}`
  overrides on `codex app-server`, so the user's `config.toml` is never written. Checked live with `mcpServerStatus/list`: Codex
  lists the server and both tools (no model turn).
- **Delivery.** The broker's registry is rebuilt from the live sessions every frame. An idle target gets the message at once; a busy
  one, or one waiting on a permission card, gets it queued and receives all queued messages as one turn when it goes idle. The
  turn's text is `[from <name> (<agent>)] <text>`, shown as a "message from another session" row, never as a user row. A message
  between sessions with different permission modes is held: the same card as the CLI's own holds, with Deliver (names the target's
  agent) or Drop, and nothing is sent without the click. The tool answers `delivered`, `queued behind a running turn`, `held for the
  user` or `refused: <why>` so the sender does not poll.
- **Idle subscriptions.** `notify_when_idle` makes the broker send the waiter a notice turn ("<name> is idle now") when the target
  next goes idle, once; it is queued if the waiter is busy then. Closing either session drops the subscription.
- **Not done.** Claude to Claude still uses the CLI's own mechanism, and the "Waiting for" row and idle-exit rules read only that,
  so a Codex waiter is not kept alive by its subscription. The build lock and the conflict guard's commit and failed-build notes stay Claude-only (they are hooks that
  select shell commands with `if`), so their wording keeps naming `SendMessage`. The guard's edit hooks do run on Codex, see the
  next section. A live run of a Codex model calling `send_message` through the real `ccx mcp peers` server, with a stand-in broker, passed
2026-12-19 ([findings](../findings/codex-mcp-send-message-2026-12-19.md)); it found that Codex asks for an MCP tool's approval
with `mcpServer/elicitation/request`, which is now a permission card (`mcp__<server>__<tool>`, answered with `action`).

## Conflict guard on Codex edits (built 2026-12-19)

With "Conflict guard" on, a Codex process gets two more hooks beside the output filter (`ccx_app::guard::codex_hook_groups`,
joined in `filter_cmd::codex_hook_groups`): `PreToolUse` and an async `PostToolUse` on the matcher `apply_patch`, both running
`& "<exe>" hook guard` (PowerShell form, no `if`). `guard::codex_payloads` turns the patch text in `tool_input.command` into one
Claude-shaped `Edit` payload per file (`*** Add/Update/Delete File:` and `*** Move to:` lines; its own `tool_use_id` per file), and
`decide_all` joins the notes. So a Codex edit lands in the same ledger as Claude's (other sessions are warned, `ccx commit-mine`
sees it) and a Codex session is warned about a file another session left uncommitted. The commit guard is a third group,
`PreToolUse` on `Bash` running the same command: `check_commit` reads the command and prints nothing unless it holds a
`git add`/`commit`, so no `if` rule is needed (about 4 ms warm per call, debug build). Verified live: a Codex `git add b.rs;
git commit` of a file another session edited produced a `commit` warning in the guard's log
([findings](../findings/codex-commit-guard-2026-12-19.md)). Not covered, and staying Claude-only: shell edits, the
failed-build note and the build lock (Codex has no failed-tool event, only `postToolUse`), read dedup and the bulk-output
hook (they act on Claude's `Read` and result shapes; Codex reads files through the shell). Verified live once for
`apply_patch` ([findings](../findings/codex-live-patch-image-2026-12-19.md)); no gain is measured.

The hooks need a trust hash from a hidden no-turn `hooks/list` run (about 3 s, cached per hook set). A warm-up never waits for
it on the window thread: `prewarm` hands the lookup to a worker (`codex_hooks::trust_in_background`), which wakes the window
when done, and the warm process starts on that frame. Only a message sent before the lookup finished still waits. A `submit`
that waited over 50 ms for the process start logs a warning, to find any other freeze there.

## Rules for later work

- Replies are attributed to `agent.name()`, never to ccx (hard rule 10 in [handoff.md](../handoff.md)).
- New UI text that says "Claude" in the sense of "the agent" uses the tokens. A grep for `Claude` in `crates/ccx-app`
  strings is the checklist; what is left is either Claude-only by nature or not yet converted (transcript rows, chips,
  tips, workflows, retro prompts).
- Agent-specific code lives behind the `Agent` value or in a driver, not in `if cfg` branches in the UI.
