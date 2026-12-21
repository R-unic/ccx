# M15: other agents, starting with ChatGPT (Codex) (planned)

Goal: pick the agent per session and keep ccx's main features across agents (retros, messaging between sessions,
permissions, history, usage, worktrees), with every label saying which agent is meant. **Gain to prove:** none claimed
yet; this is breadth. Each feature that ships for Codex must still show its own measured gain or be left off for it.

Built so far: the grouped model list with installed Ollama models, the local spawn and the first-run card (design/agents.md, "Model list and local models"), the `Agent` type, the `agent` setting, settings wording and the protocol findings
([design/agents.md](../design/agents.md), [findings/codex-protocol.md](../findings/codex-protocol.md)).

## Steps

1. **Live spike with `codex app-server` (partly done 2026-12-18:
   [findings](../findings/m15-spikes-2026-12-18.md), `fixtures/codex/session.jsonl`; `turn/steer` run live 2026-12-19 through `Session::steer_text`: one turn, accepted mid-turn, the turn ended `success` and its final message followed the new instruction; `steer_text` returns false until the turn has started, which took a few seconds on a cold process; the composer still queues by default and does not call it).** Record real JSON-RPC output as scrubbed fixtures under
   `fixtures/codex/`: `initialize`, `thread/start`, `turn/start` with a text reply, a command needing approval
   (`item/commandExecution/requestApproval`), a file change, `turn/interrupt`, `thread/resume`, rate limits. A few short
   turns on the ChatGPT login; state the turn count and wait for the owner's OK first. Never open `~/.codex/auth.json`.
2. **Driver (built; chat and resume verified live, the rest on a mock only: `ccx_proto::codex` and the `Session` wiring, see [design](../design/agents.md#codex-driver-in-session-built-2026-12-18); images, live mode changes and file-change cards are built against the schema and the mock; live approval, interrupt and mode-change runs done 2026-12-18 ([findings](../findings/codex-live-approvals-2026-12-18.md)); a live `fileChange` card and an image run done 2026-12-19, [findings](../findings/codex-live-patch-image-2026-12-19.md)).** Split `ccx-session` into a protocol-neutral event stream and per-agent drivers: the existing stream-json
   reader for Claude, a JSON-RPC client for Codex that maps items to the same `Transcript` rows (assistant text,
   reasoning, command and file-change tool cards, plan, diff, token usage). Permission cards map to the approval
   requests. Spawn through `ccx-proc` (hidden, Job Object, `.cmd` shims).
3. **Agent picker (built 2026-12-18: Settings > Code > Coding agent, the ChatGPT row in the composer's model list, a
   per-session `agent`, the agent's name and glyph on reply bylines, sidebar marks on live and recent rows (recent rows
   from `state.json` `agents`), and the account chip, Edit, Rewind and Remote Control disabled for Codex; still open:
   Codex ignores the Claude model list until it has its own, and the per-capability gates for hooks-based features wait
   for step 7).** Settings > Code row and a per-session choice in the new-session flow; sidebar rows and the
   transcript show the agent's name and a generic avatar. Disable what `Capabilities` says is missing.
   **Sidebar agent icon (live rows built; recent rows blocked on data that does not exist yet):** a small generic mark (no vendor logos) on
   each session row, tooltip `Agent::name()`, dim colour (text colour on the current row), hidden while only one agent
   has been used (`agents_used`). Live rows (`sidebar.rs`, "live" rows) and recent rows both get it. Needs first: (a)
   the agent recorded per session when it starts (today only the global `settings.agent` exists; `live_rows()` carries
   none, so add a `live_agent(uid)` helper beside `live_session_id` rather than widening the tuple); (b) for recent
   rows, the agent stored per saved session, either an `agent` field on `ccx_history::SessionInfo` or a ccx-side map
   keyed by session id (older sessions default to Claude), which step 4 provides once Codex threads are listed. Test:
   a unit test for the glyph and name pick, a GPUI test that a Codex live row renders the Codex mark, and a mock-scenario
   screenshot. (Built: the recent-row record is `State::set_agent_key`, written once a live session reports its id; the
   mark shows under the same `show_agent_marks` rule. Not yet done: the screenshot.)
4. **History (list and reopen built 2026-12-18, mock only: [design](../design/agents.md#saved-chatgpt-threads-built-2026-12-18-checked-against-the-mock-only); paging (`cursor`) and a server-side title search (`searchTerm`) built in `codex_history::list_threads_page`, tested on the mock and run live 2026-12-19 with no turn: two pages of 2 threads without overlap, and a title word found its thread (`real_codex_thread_list_pages_and_searches_with_no_turn`); the sidebar search box now adds ChatGPT threads whose title matches, from `thread/list` `searchTerm` (only when ChatGPT is in use); a "More ChatGPT" link beside the sidebar's Drafts/Archived toggles (shown when `thread/list` returns a next cursor) lists 30 more threads per click, built but not yet seen in a screenshot; the global search overlay (Ctrl+Shift+F) appends title matches the same way, built 2026-12-20 and unit-tested only; still open: searching ChatGPT message text, which has no index).** List, search and reopen Codex threads through `thread/list` and `thread/read`, not by reading
   `~/.codex` files, and feed the search index.
5. **Retros and workflows (started 2026-12-18: the retro prompt names the reviewed session's product through
   `RetroInput.product`; `signals::from_thread` and `improve::retro_thread` turn a `thread/read` result into the same
   signals and inbox proposals, tested on hand-built entries; `retro::CodexRetroRun` runs the retro through
   `codex exec --output-schema` ([findings](../findings/codex-exec-retro-2026-12-18.md), verified live once); built
   2026-12-18: the `retro_agent` / `workflow_agent` settings and pickers, a per-workflow `agent` key, and "Run retro"
   on ChatGPT sessions, run live once end to end through the runner and `codex exec`
   ([design](../design/automation.md)); still open: the same through the app's own buttons, and a Codex workflow that
   needs approvals).** `ccx-workflow` builds its retro and workflow prompts with Claude wording and runs
   `claude`: make the prompt text and the runner agent-aware, and read signals from either history.
6. **Messaging between sessions (built 2026-12-18 on mocks and a no-turn Codex check; a live Codex `send_message` call through the real peers server passed 2026-12-19 with a stand-in broker ([findings](../findings/codex-mcp-send-message-2026-12-19.md)); still open: the same inside a real ccx window;
   [design](../design/agents.md#messages-between-sessions-of-any-agent-built-2026-12-18))** (plan: [agent-accounts-and-messaging.md](agent-accounts-and-messaging.md#b-messaging-broker)). Codex has no `SendMessage`. Build a ccx-side broker: a session's outgoing
   message becomes a user turn (or a steer, `turn/steer`) in the target session, with the same sender rows, held-message
   cards and idle subscriptions as today. Mixed Claude and Codex rooms then work too.
7. **Guards (spiked 2026-12-18, no turn: a host can register hooks per process with `-c hooks.<Event>=[...]`, shown as
   `sessionFlags`; they run only once trusted per process with `-c hooks.state=...` (hash from a no-turn `hooks/list`),
   and then get Claude's payload shape on stdin, verified live; [findings](../findings/codex-hooks-2026-12-18.md);
   reply formats verified live the same day, Claude's JSON deny, rewrite plus context and exit 2 all work;
   built: the output filter's PowerShell form (`ccx_filter::chain::rewrite_ps`, `ccx hook pre-tool --codex`; plain
   read-only git only), and wired into the Codex spawn (`SessionConfig::codex_hooks`, `ccx_session::codex_hooks`: the
   overrides plus a cached no-turn `hooks/list` trust lookup in `Session::start`; run live once, the filter rewrote
   `git status`; the hook command must be `& "<exe>" ...` because Codex runs hooks in PowerShell, and the timeout key
   is `timeout`);
   built 2026-12-19: the conflict guard's edit hooks on `apply_patch` (path parsing from the patch text, one live turn,
   [findings](../findings/codex-live-patch-image-2026-12-19.md)); built 2026-12-19: the commit guard on Codex's `Bash` (selection inside the hook, one live turn,
   [findings](../findings/codex-commit-guard-2026-12-19.md)); decided Claude-only: the failed-build note and build lock (Codex
   has no failed-tool event), read dedup and the bulk-output hook (Claude's `Read` and result shapes); still open: a measured gain
   from the filter and the guard on Codex; Codex rejects the
   `if` hook field (the process fails to start), accepts `async`, and names its edit tool `apply_patch` with the patch
   text in `tool_input.command`; see the findings; none of the current hooks is safe on Codex as it is, so the guards
   stay Claude-only until then).** The conflict guard, build lock, output filter and read dedup are hooks in Claude's inline settings. Check
   whether Codex's hook configuration can carry them (`hooks/list`, `hook/started`); otherwise do them from approval
   interception, or mark them Claude-only.
8. **Usage and accounts (started 2026-12-18: a ChatGPT session is no longer filed under the active Claude account, so its
   rate-limit windows cannot overwrite that account's meter; the plan-usage chip and Context card now show a ChatGPT session's own windows named by their length (`windowDurationMins`; a free plan has one 30-day window, live 2026-12-18), checked on injected windows and a live run; built: one `account/rateLimits/read` once the thread is ready, so the meter shows before the first turn (mock and unit test only; a failed read is only logged); the ledger gets one `Turn` line per ChatGPT turn from the change in token totals (design/agents.md); the read is repeated when each turn ends (built; both reads run live 2026-12-20, [findings](../findings/codex-rate-limit-reads-2026-12-20.md)); still open: seeing the meter move after a longer turn).** Map `account/rateLimits/read` and `thread/tokenUsage/updated` to the usage meter and
   ledger. `cswap` stays Claude-only; Codex accounts are ccx-owned `CODEX_HOME` profiles, planned in
   [agent-accounts-and-messaging.md](agent-accounts-and-messaging.md#a-accounts-behind-a-trait).
9. **Reword the rest (started 2026-12-18: the permission, question and plan cards, the tray notifications, the "always allow" and permission-mode notices and the follow-up notice use the session's
   agent name; also the start screen, the no-folder tooltips, the merge-conflict notice, the handoff suggestion, the
   notification test and the git panel's "edits" button and chip; 2026-12-20: the plan-feedback and deny-message boxes, the separate-copy hint, the window title, the Run-button tooltip, the unused-MCP tip, the system-prompt box and the usage panel's own-runs note; left Claude-only on purpose: held messages, rewind,
   limit wrap-up, hot reload).** Transcript rows, chips, tips, tray text, workflows and retro screens still say "Claude" in
   places; convert them to `{agent}`/`agent.name()`. Update README and the screenshots.

## Local models through Ollama (planned, unverified)

Goal: run a session on a model served by a local Ollama, with no cloud account or usage cost. **Gain to prove:** none
claimed; this is breadth and offline use. Quality and speed of local models will differ a lot, so show that in the UI
rather than hide it.

Two routes; pick by spike, not by guess:

- **A. Claude Code against Ollama.** Ollama advertises an Anthropic-compatible endpoint. Spawn `claude` with
  `ANTHROPIC_BASE_URL=http://localhost:11434` and `--model <ollama model>` through the existing driver, so every ccx
  feature (hooks, permission cards, retros, messaging) keeps working unchanged. ccx only sets env for the child process;
  it still never calls an API itself and never touches tokens (use a dummy auth value only if the CLI insists, and check
  that it does not overwrite stored credentials). Cheapest route; risk is tool-use quality and missing features
  (thinking, caching, images) on small models.
- **B. Codex `--oss`.** Codex can target a local Ollama provider; reuse the Codex driver from step 2 above. Depends on
  M15 steps 1-2 landing first.

Steps:

1. **Spike (done 2026-12-18, route A blocked for the two installed tool models by their chat template:
   [findings](../findings/m15-spikes-2026-12-18.md)).** Check the installed Ollama version and that its Anthropic-compatible route exists; list models
   from `GET /api/tags` (local, no auth). Run 2-3 short turns through route A with a tool-capable model and record
   scrubbed fixtures under `fixtures/ollama/`. Never run the account-bound `claude` login path for this: use an isolated
   config dir so stored accounts are untouched. State the model, turns and expected time and wait for the owner's OK.
2. **`Agent::Local` (or an `endpoint` field on the session).** Extend the `Agent` type with a provider that carries base
   URL and model; `Capabilities` marks what is missing (usage meter, accounts, cache stats, images, thinking).
3. **Detection.** Probe `localhost:11434` on demand (settings open, new-session flow), never in the background; hidden
   spawn and no console flash if `ollama` has to be run. Show "Ollama not running" with the start command, not an error
   toast.
4. **Picker.** Model list from `/api/tags` in the new-session flow and Settings; label transcript replies with the model
   name, not "Claude". Context window comes from the model, so the context gauge reads it from `/api/show`.
5. **Usage.** Tokens counted from the stream, cost shown as local (zero), no `cswap`, no rate-limit meter.
6. **Guards and safety.** Keep permission cards on; small models mis-call tools more often, so default to asking, and
   never offer `--dangerously-skip-permissions`.
7. **Docs.** `docs/design/agents.md`, `docs/settings.md` (setting, env), README once shipped; screenshot via a mock
   scenario with an Ollama-labelled agent.

Open: does Claude Code accept a non-Anthropic model id without a version check? Which Ollama models handle Claude Code's
tool schema well enough to be worth listing as "recommended"? Both need the spike.

## Open questions

- Does Codex's hook or notify mechanism let ccx add context before a tool call without a model turn?
- Is `thread/fork` + `thread/revert` enough for rewind and branches?
- Windows sandbox: Codex has its own (`windowsSandbox/*`); how does that interact with ccx's permission cards?
