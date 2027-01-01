# Agents (M15, built)

ccx drives one coding agent per session: Claude through the `claude` CLI, or ChatGPT through OpenAI's `codex` CLI, signed in with
a ChatGPT account. Both kinds run side by side in one window. ccx is only the client: each reply carries its agent's name.
What the protocol offers is in [findings/codex-protocol.md](../findings/codex-protocol.md), what ran live in
[findings/m15-chatgpt-2026-12-21.md](../findings/m15-chatgpt-2026-12-21.md), and what is left in
[roadmap/agents.md](../roadmap/agents.md). No gain over Claude is claimed for ChatGPT sessions.

## What a ChatGPT session has

| Feature | In a ChatGPT session |
|---|---|
| Chat, tool cards, Thought rows, images | Same as Claude |
| Permissions | Same cards, over three modes in Codex's terms: "Ask before running", "Workspace write", "Plan mode" |
| Plan review, questions | Same plan panel and question cards |
| Model and effort | Changed in place; the next turn uses them |
| `/` menu | `/compact`, `/review` and Codex's skills |
| Queue and Send now | Same queue; **Send now** joins the running turn (`turn/steer`) instead of interrupting it |
| Rewind, edit a message, Branches | Same, through copies of the Codex thread |
| History, search, rename, archive | Same list; search asks Codex. Delete moves the thread to Codex's archive |
| Separate copy, merge back | Same; ccx makes the git worktree itself |
| Messages between sessions | Both directions between any two sessions, through ccx's own tools |
| Conflict guard, commit guard, `ccx commit-mine`, output filter | Built as Codex hooks. No gain measured on Codex |
| Accounts | Several ChatGPT logins, one per session; plan and usage windows on the Accounts page |
| Commit message drafts, retros, workflows, handoff, follow-up sessions | Run on ChatGPT too |
| Hot reload | Running sessions are handed to the new build |

**Claude only**, hidden or dimmed for ChatGPT: Remote Control, fast mode and Ultracode, cost in dollars, account switching and
auto-switch through `cswap`, the build lock and the failed-build note (Codex has no event for a failed tool), read dedup and
the bulk-output hook (they act on Claude's `Read`), and edits made through shell commands in the guard's ledger.

## The agent of a session

- **`ccx_session::Agent`** (`agent.rs`): `Claude` | `Codex`, with `name()` (what replies are attributed to: "Claude",
  "ChatGPT"), `product()` ("Claude Code", "Codex"), `cli()` (`claude`, `codex`), `key()` (the settings value) and
  `capabilities()`.
- **`Capabilities`**: what the agent's own CLI offers (`cswap_accounts`, `resume_at`, `remote_control`, ...). A feature whose
  flag is off is hidden or dimmed for that agent's sessions rather than failing when used.
- **`SessionConfig::agent`** (default `Claude`) decides the program and its arguments (`app-server` for Codex), so an agent can
  never be spawned with the other's flags.
- **Setting `agent`** (`"claude"` or `"codex"`, default `claude`): the agent new sessions use. It decides what is
  spawned, so a hand or Claude edit while ccx runs is refused like `env` (see `refuse_gated`) and it is read at startup.
  Settings > Code > "Coding agent" sets it (`ChatView::set_agent`). Each session (`LiveSession::agent`) takes the agent
  active when it is created and keeps it; a blank session on screen follows a change (its warmed-up process is dropped).
  Codex sessions run `codex` from PATH (the mock stands in under `--mock`), have their own models and effort levels
  (below), and show the Remote Control switch dimmed (`Capabilities::remote_control`). Sidebar live rows carry a generic mark
  (diamond Claude, triangle ChatGPT; tooltip `Agent::name()`) once the first-run picks name both agents or a live row
  is not Claude's (`show_agent_marks`).
- **ChatGPT models.** Opening the model list reads `model/list` once on a worker thread (`codex_history::list_models`) and shows one row per model the login can use under *GPT*; picking one runs Codex on it, in a started session from its next turn on (`codex_model`, saved for new ones). The list opens on the session's own agent. With no pick, a Codex session asks `model/list` itself before `thread/start` and uses the login's default: without it Codex takes the model named in the user's own `config.toml`, which a ChatGPT login may not be allowed to use. Stopping a warm process on purpose (changing agent) no longer reports its exit as "Session process exited with code 1". **ChatGPT effort.** In a Codex session the effort chip lists the levels the session's model reports in `model/list` (`supportedReasoningEfforts`, e.g. low / medium / high / xhigh, with Codex's descriptions), and *Auto* shows the model's `defaultReasoningEffort`; Claude's levels, the `CLAUDE_CODE_EFFORT_LEVEL` note and Ultracode are not shown. The pick (`codex_effort`, saved apart from the Claude effort) goes out as `effort` on every `turn/start`, and only while the current model lists it, so a level of another model or Claude's `max` is never sent.
- **Picking in the session.** The model list's "ChatGPT (Codex)" row sets the agent like the setting does (same rules: a
  blank session follows, a started one keeps its own); picking a Claude or local model while ChatGPT is the default goes
  back to Claude. Reply bylines read `Agent::name()` with a generic glyph (sparkle Claude, triangle ChatGPT). The agent of
  a live session is saved in `state.json` (`agents`, session id -> key, only non-Claude; none means Claude), so recent rows
  get the same mark.
- **Wording.** Settings text about the agent in general uses the tokens `{agent}`, `{product}` and `{cli}`, expanded by
  `ccx_session::agent::expand` for the active agent. Notices, tips, cards and tooltips in a session name that session's agent.
  Text about a thing only Claude has stays literal: `CLAUDE.md`, `~/.claude/...`, the claude.ai connectors, `cswap`, and the
  legal notice (which also names OpenAI's trademarks).
- **Side panel.** A ChatGPT session shows its model by Codex's display name, its context and token counts and its MCP servers. The
  price, Remote Control and read-dedup rows are left out.

## Model list and local models

- **Picker.** The composer's model list is grouped: *Claude* (the fixed list), *GPT* (what `model/list` says the login can use)
  and *Local*. *Local* lists only what Ollama has installed (`GET /api/tags`, embedding models left out). It is
  asked on a worker thread (the window never waits on it) while the list is open, every 2 s until it closes
  (`local_models.rs`, `chips.rs`). If nothing answers and `ollama` is installed, ccx starts a hidden `ollama serve` once
  (local address only; it keeps running after ccx exits). Not installed shows that; an empty install shows how to pull one.
- **Id.** A local pick is stored as `ollama:<name>` in `model` (settings and per-session). `--model` gets the bare name.
- **Spawn.** The same `claude` driver with `ANTHROPIC_BASE_URL` (Ollama's address, `OLLAMA_HOST` honoured),
  `ANTHROPIC_AUTH_TOKEN=ollama` and `CLAUDE_CONFIG_DIR=%APPDATA%\ccx\ollama-config`, set last so settings cannot override
  them. Stored accounts are never touched, no `cswap` pin, no ledger line. Changing to or from a local model restarts the
  process (the address is spawn-time).
- **Models that cannot work are greyed out, with the reason.** For each installed model ccx asks `POST /api/show` once per
  digest. One without `tools` cannot run an agent, and one whose chat template takes only a single leading system message
  fails on every request ([findings](../findings/m15-chatgpt-2026-12-21.md#c-local-models-through-codex-route-b-ollama-04021)).
  An older Ollama that does not report this greys nothing out. No local model has completed a turn yet
  ([roadmap](../roadmap/agents.md)).
- **First run.** Until answered or skipped (`onboarded` in settings; a settings file from before it counts as answered), the
  start screen shows a card: which of Claude Code, ChatGPT (Codex) and local models you use, whether each CLI is installed and
  signed in (`claude auth status`, `codex login status`; only the yes/no is read), and a Sign in button that runs the CLI's own
  `claude auth login` / `codex login` hidden and opens the printed URL. Codex's status is asked only after **Check sign-in**
  ([when `codex` is started](#saved-chatgpt-conversations)). More accounts are added on the Accounts page.
- **Install for me.** When `claude` or `cswap` is missing, the card and the Accounts page offer to install what is (a
  `--claude` path that does not work is not offered). ccx runs the official commands hidden: `irm
  https://claude.ai/install.ps1 | iex`; for `cswap`, `uv tool install claude-swap`, after `irm
  https://astral.sh/uv/install.ps1 | iex` if `uv` is missing. All go to `%USERPROFILE%\.local\bin` for the current user.
  The window takes them up without a restart. ccx keeps that folder on its own PATH; it does not edit the user's PATH
  itself, though uv's installer does. Until `claude` is there, no idle session is started, so the card is not replaced by
  a "Could not start" notice. A `cswap` installed this way is updated in the background from the next start.
  ([run on a sandbox profile](../findings/installers-2026-12-31.md).)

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
- **More kinds.** Plans and Codex's questions become the plan panel and question cards, compaction and sub-agents become their
  rows, and a model that Codex swapped is named. A server request nobody can answer is refused, so the turn does not hang.
  Fixtures: `fixtures/codex/` (`plan_mode`, `question` and `compact` recorded by `tools/spike_codex_features.py`).
- **Questions Codex does not wait for.** `request_user_input_async` returns at once and the turn goes on, so the card is
  raised when the question arrives, not when the turn ends ([findings](../findings/codex-async-question-2026-12-28.md)).
  A pick made while the turn runs joins it (`turn/steer`), a skip says so the same way, and a card still open when the turn
  ends well is answered by the next message. ChatGPT sessions are also told never to answer their own question
  (`ask::CODEX_PROMPT`, sent whether or not the efficiency rules are on).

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
- **Policy.** The permission mode picks `(approvalPolicy, sandbox)` (`SessionConfig::codex_policy`): "Ask before running"
  `untrusted` + `workspace-write`, "Workspace write" `on-request` + `workspace-write`, "Plan mode" `untrusted` + `read-only` with
  Codex's own plan mode. Never `never` or `danger-full-access`. Auto has no Codex counterpart, so it is not listed and a
  remembered Auto shows as Workspace write.
- **Turns.** `send_user_text` starts a turn, `interrupt` sends `turn/interrupt` for the current turn (nothing when none is
  running), `busy` clears on `turn/completed`. The ledger gets one `Turn` line per turn from the change in token totals.
- **Approvals.** `allow_tool`, `allow_tool_for_session` and `deny_tool` answer the request with `accept`, `acceptForSession` or
  `decline`/`cancel`, chosen from that request's `availableDecisions`.
- **Images.** Pasted images go in front of the text as `{"type":"image","url":"data:<type>;base64,..."}`.
- **Steering.** `turn/steer` adds a message to the running turn. If the turn ends just before it arrives, the message starts
  the next one.
- **Commands.** `/compact` runs `thread/compact/start` and `/review` runs `review/start` (the uncommitted changes, or what you
  write after it). A message that starts with a skill's name carries that skill.
- **Live changes.** A new permission mode, model or effort needs no restart: the next `turn/start`
  carries it once (`turn/start` overrides apply to that turn and later ones). Plan maps to `readOnly`, the rest to `workspaceWrite`.
- **File changes.** `fileChange` items are `Edit` cards: `file_path` is the first change's `path`, `changes` holds the real
  `[{path, kind: {type: add|delete|update, move_path}, diff}]` list (schema `FileUpdateChange`). The approval request
  names only `itemId`, so the translator keeps each item's input from `item/started` and fills the permission card from it.
- **A thread that cannot be opened** (another program has it open) ends the turn with Codex's error; the next message tries again.
- **Hot reload.** The process, its connection state, model and effort go to the new build, which reads the rows back with
  `thread/read`. Parked sessions reopen through Codex.
- **Not sent to Codex.** Claude's control lines (context breakdown, held-message calls, Remote Control) and a `cswap` pin.
- **Shell guidance** (`customize::CODEX_SHELL`, about 60 words, ChatGPT sessions only). The sandbox keeps `.git` read-only, so an
  approved `git commit` still failed and the model stopped. It is told to ask for escalated permissions on the first call, and
  to join commands with `;` because Windows PowerShell rejects `&&`
  ([findings](../findings/m15-chatgpt-2026-12-21.md#e-codexs-sandbox-and-git-windows)).

## Saved ChatGPT conversations

Codex keeps them; ccx asks its app-server (`ccx_session::codex_history`) and never reads `~/.codex`. One hidden server per login is
kept for these calls, so only the first pays the start. All of it runs on worker threads.

**`codex` is not started until ChatGPT is used in this run of ccx**, whatever earlier runs did. It is in use once a ChatGPT
session is on screen or running (the default `agent` is `codex`, a pick in the model list, a workflow), or after **Show
ChatGPT sessions** at the end of the sidebar list, **Check sign-in** on the Accounts page or first-run card, or **Add a
login**. It then stays in use until ccx closes. Until then:

- saved ChatGPT sessions are not listed (the sidebar offers **Show ChatGPT sessions** if any ran before) or searched;
- the model list shows one "ChatGPT (Codex)" row instead of the login's models;
- the Accounts page and first-run card say whether `codex` is installed, but not who is signed in;
- hook trust is not looked up.

- **List.** `thread/list` for the project's folder and its separate copies, merged with the Claude sessions by recency. **Show
  older ChatGPT sessions** at the end of the list loads 30 more. Pins, rename, archive and order work as for any row. A
  listing that gets no answer in 20 s is asked once more on a fresh server (it takes under 0.2 s when Codex is healthy);
  one that still fails keeps the rows already shown. Codex's stderr is read all the time, or a full pipe would block it.
- **Open.** `thread/read` fills the transcript with rows, plans and tool cards, each with its turn's time, and messages from other sessions read back as
  such. The session is a ChatGPT one whatever new sessions use, and the next message resumes the thread. Opening a saved Claude
  session likewise forces Claude.
- **Rewind, edit, Branches.** Going back to a message copies the thread up to the turn before it (`thread/fork` with `lastTurnId`,
  on the session's model). The copy knows nothing of the cut turns, and the original stays. Codex keeps the turn ids in a copy,
  which is how the Branches page joins the two.
- **Search.** The sidebar box and Ctrl+Shift+F ask Codex (`thread/search` for message text, `thread/list` for titles), so ccx
  keeps no index of its own. A hit opens the conversation at the match. Filters such as `tool:` cover Claude sessions only.
- **Delete** moves the thread to Codex's archive (`codex unarchive <id>` brings it back). For a session that is still
  open, ccx closes it and waits up to 5 s for Codex to let go of the thread.

## Separate copies

Codex has no `--worktree`, so with "Separate copy" on ccx makes the git worktree itself
(`ccx_git::add_session_worktree`, `.claude/worktrees/chatgpt-<word>-<word>` on a branch of that name, from the current commit)
while Codex starts, and then starts the thread in it. From there the chip, the Git card, merging back and follow-ups treat it
like a Claude copy. `.claude/worktrees/` goes into `.git/info/exclude`, the line Claude Code adds as well.

- A worktree holds only committed files, so an `AGENTS.md` that ccx made in the main checkout is missing there. Codex is told
  to read `CLAUDE.md` instead (`project_doc_fallback_filenames`); nothing is written into the copy.
- `state.json` keeps which session ran in which copy. That is how the project's list finds it, also after the copy is gone. The
  conversation then goes on in the project's folder, and a notice says so.
- If the copy cannot be made (a repository without a commit), the session ends with the reason. It never falls back to the main
  checkout.

## ChatGPT logins

Codex's own login (`~/.codex`) is "Login 1". **Add login** on the Accounts page makes `%APPDATA%\ccx\codex\<n>`, which Codex
uses as its `CODEX_HOME`: `codex login` signs in there, and that login's conversations stay there. ccx stores a number and a
label, and never reads what is in the folder (`chat/chatgpt_logins.rs`).

- **Accounts page.** Who is signed in, the plan and its usage windows, from `account/read` and `account/rateLimits/read`. Buttons:
  Sign in, Sign out, Use for new sessions, and Remove. Remove takes a second click, is refused while a session runs on the
  login, and moves the folder to the Recycle Bin.
- **Per session.** With more than one login a chip under the message box picks it before the first message. After that the
  conversation stays on its login, because Codex cannot open a thread from another home. Rewind, search, hot reload and
  reopening all use the login the thread ran on. A follow-up session can name one ("on account 2").
- **Not `cswap`.** Two ChatGPT sessions can run on two logins at once with nothing switched globally. There is no auto-switch.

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
  the secret `<app token>.<session uid>`, so a call is attributed to the session whose process made it. A message goes through the
  agent's normal permission card. `list_sessions` is marked read-only, so ChatGPT lists without asking. The tool definitions are 703 characters (about 175 tokens, estimated), paid on every request of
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
- **Another project.** A first message to a session on another repository is refused once, naming both folders; sent
  again it goes, and an answer to a message received is never refused
  ([why](sessions.md#messages-to-another-project)).
- **Idle subscriptions.** `notify_when_idle` makes the broker send the waiter a notice turn ("<name> is idle now") when the target
  next goes idle, once; it is queued if the waiter is busy then.
- **Waiting.** A sender that asked for a notice shows "Waiting for <name>" like a Claude session does, with **Stop waiting**, and is
  not stopped by the idle exit meanwhile. `send_message` with `notify_when_idle` and no text only subscribes. Closing the other
  session, or dropping a held message, ends the wait and says so. So does a minute of quiet there with no answer
  ([Waiting for another session](sessions.md#waiting-for-another-session)).
- **Guard wording.** The conflict guard names `send_message` when either side is a ChatGPT session, because Claude's `SendMessage`
  reaches only Claude sessions. Claude to Claude still uses the CLI's own mechanism.
- **Wording.** For both agents the rows read "Sent a message" and "Listed the open sessions", and the card "ChatGPT wants to send a
  message", whichever tool was used.
- **Checked live** between two ChatGPT sessions in a ccx window
  ([findings](../findings/m15-chatgpt-2026-12-21.md#g-messages-between-two-chatgpt-sessions-in-a-ccx-window)). Between Claude and ChatGPT it is
  tested on the mocks only. Codex asks for an MCP tool's approval with
  `mcpServer/elicitation/request`, which is a permission card (`mcp__<server>__<tool>`, answered with `action`).

## Guards and committing

With "Conflict guard" on, a Codex process gets two more hooks beside the output filter (`ccx_app::guard::codex_hook_groups`,
joined in `filter_cmd::codex_hook_groups`): `PreToolUse` and an async `PostToolUse` on the matcher `apply_patch`, both running
`& "<exe>" hook guard --codex` (PowerShell form, no `if`). `guard::codex_payloads` turns the patch text in `tool_input.command` into one
Claude-shaped `Edit` payload per file (`*** Add/Update/Delete File:` and `*** Move to:` lines; its own `tool_use_id` per file), and
`decide_all` joins the notes. So a Codex edit lands in the same ledger as Claude's (other sessions are warned, `ccx commit-mine`
sees it) and a Codex session is warned about a file another session left uncommitted. The commit guard is a third group,
`PreToolUse` on `Bash` running the same command: `check_commit` reads the command and prints nothing unless it holds a
`git add`/`commit`, so no `if` rule is needed (about 4 ms warm per call, debug build). Verified live: a Codex `git add b.rs;
git commit` of a file another session edited produced a `commit` warning in the guard's log
([findings](../findings/codex-commit-guard-2026-12-19.md)). Not covered, and staying Claude-only: shell edits, the
failed-build note and the build lock (Codex has no failed-tool event, only `postToolUse`), read dedup and the bulk-output
hook (they act on Claude's `Read` and result shapes; Codex reads files through the shell). Verified live once for
`apply_patch` ([findings](../findings/codex-live-patch-image-2026-12-19.md)); no gain is measured. New filter-ledger
entries carry the source agent and shell session, and guard cost-log entries carry the agent, so Codex calls can be
measured separately. Older filter entries remain unattributed.

**`ccx commit-mine`** works from ChatGPT's shell. It takes the session from `CODEX_THREAD_ID`, and the guard names it in the form
that shell needs: `& '<ccx.exe>' commit-mine ... | Out-String`, with escalated permissions. Run live, it committed ChatGPT's
hunk and left the other session's line.

**Commit message drafts** in the Git card come from the session's own agent (`ccx_git::draft`): `claude -p` on haiku, or
`codex exec --ephemeral --ignore-user-config` on the session's model at low effort.

The hooks need a trust hash from a hidden no-turn `hooks/list` run (about 8 s on a cold Codex, under 3 s after), cached
per program, hook set and login folder, so one lookup serves every session. ccx starts it at launch when ChatGPT is in use,
and a warm-up never waits for it on the window thread: `prewarm` hands the lookup to a worker
(`codex_hooks::trust_in_background`), which wakes the window when done, and the warm process starts on that frame. Only a
message sent before the first lookup finished still waits. A failed lookup is believed for 60 s. A `submit` that waited
over 250 ms for the process start logs a warning (over 50 ms: an info line), to find any other freeze there.

## Rules for later work

- Replies are attributed to `agent.name()`, never to ccx (hard rule 10 in [handoff.md](../handoff.md)).
- New UI text that says "Claude" in the sense of "the agent" uses the session's agent name or the tokens. A grep for `Claude` in
  `crates/ccx-app` strings is the checklist; what is left there is Claude's by nature.
- Agent-specific code lives behind the `Agent` value or in a driver, not in `if cfg` branches in the UI.
- A session's agent is `LiveSession::agent`, never the `agent` setting: a new session that continues another one (handoff,
  follow-up, copy) takes the agent, model, effort and login from it.
