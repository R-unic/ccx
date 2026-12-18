# M15: other agents, starting with ChatGPT (Codex) (planned)

Goal: pick the agent per session and keep ccx's main features across agents (retros, messaging between sessions,
permissions, history, usage, worktrees), with every label saying which agent is meant. **Gain to prove:** none claimed
yet; this is breadth. Each feature that ships for Codex must still show its own measured gain or be left off for it.

Built so far: the `Agent` type, the `agent` setting, settings wording and the protocol findings
([design/agents.md](../design/agents.md), [findings/codex-protocol.md](../findings/codex-protocol.md)).

## Steps

1. **Live spike with `codex app-server` (not done).** Record real JSON-RPC output as scrubbed fixtures under
   `fixtures/codex/`: `initialize`, `thread/start`, `turn/start` with a text reply, a command needing approval
   (`item/commandExecution/requestApproval`), a file change, `turn/interrupt`, `thread/resume`, rate limits. A few short
   turns on the ChatGPT login; state the turn count and wait for the owner's OK first. Never open `~/.codex/auth.json`.
2. **Driver.** Split `ccx-session` into a protocol-neutral event stream and per-agent drivers: the existing stream-json
   reader for Claude, a JSON-RPC client for Codex that maps items to the same `Transcript` rows (assistant text,
   reasoning, command and file-change tool cards, plan, diff, token usage). Permission cards map to the approval
   requests. Spawn through `ccx-proc` (hidden, Job Object, `.cmd` shims).
3. **Agent picker.** Settings > Code row and a per-session choice in the new-session flow; sidebar rows and the
   transcript show the agent's name and a generic avatar. Disable what `Capabilities` says is missing.
4. **History.** List, search and reopen Codex threads through `thread/list` and `thread/read`, not by reading
   `~/.codex` files, and feed the search index.
5. **Retros and workflows.** `ccx-workflow` builds its retro and workflow prompts with Claude wording and runs
   `claude`: make the prompt text and the runner agent-aware, and read signals from either history.
6. **Messaging between sessions.** Codex has no `SendMessage`. Build a ccx-side broker: a session's outgoing
   message becomes a user turn (or a steer, `turn/steer`) in the target session, with the same sender rows, held-message
   cards and idle subscriptions as today. Mixed Claude and Codex rooms then work too.
7. **Guards.** The conflict guard, build lock, output filter and read dedup are hooks in Claude's inline settings. Check
   whether Codex's hook configuration can carry them (`hooks/list`, `hook/started`); otherwise do them from approval
   interception, or mark them Claude-only.
8. **Usage and accounts.** Map `account/rateLimits/read` and `thread/tokenUsage/updated` to the usage meter and
   ledger. `cswap` stays Claude-only; show the single ChatGPT login instead.
9. **Reword the rest.** Transcript rows, chips, tips, tray text, workflows and retro screens still say "Claude" in
   places; convert them to `{agent}`/`agent.name()`. Update README and the screenshots.

## Open questions

- Does Codex's hook or notify mechanism let ccx add context before a tool call without a model turn?
- Is `thread/fork` + `thread/revert` enough for rewind and branches?
- Windows sandbox: Codex has its own (`windowsSandbox/*`); how does that interact with ccx's permission cards?
