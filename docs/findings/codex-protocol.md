# Codex app-server protocol (CLI 0.179.0, 2026-12-18)

How obtained: `npm i -g @openai/codex` (codex-cli 0.179.0), then `codex app-server generate-json-schema --out <dir>`.
That prints the protocol's JSON Schema and **runs no model turn**, so it cost no usage and read no credentials
(`codex login status` printed only "Logged in using ChatGPT"). Nothing below has been run against a live turn yet: the
live spike is [roadmap/agents.md](../roadmap/agents.md) step 1.

## Which interface to drive

| Interface | Fit |
|---|---|
| `codex exec --json` | One non-interactive run per process, JSONL events. No permission prompts to a host, no interrupt, no steering. Too small for a chat window. |
| `codex app-server` (JSON-RPC 2.0 over stdio, experimental) | Threads, turns, interrupt, steering, approvals as server requests, rate limits, rename, compact, fork, resume. The closest match to `claude -p --input-format stream-json` plus `--permission-prompt-tool stdio`. **Chosen.** |
| `codex mcp-server` | Exposes Codex as tools to another agent; not a client protocol. |

## Messages we map (names from the generated schema)

Client requests: `initialize`, `thread/start`, `thread/resume`, `thread/fork`, `thread/name/set`, `thread/compact/start`,
`thread/read`, `thread/list`, `thread/archive`, `turn/start`, `turn/interrupt`, `turn/steer`, `model/list`,
`account/read`, `account/rateLimits/read`, `account/usage/read`, `skills/list`, `hooks/list`, `mcpServerStatus/list`,
`command/exec`, `review/start`, `thread/inject_items`.

Server requests (the host must answer, as with Claude's `can_use_tool`): `item/commandExecution/requestApproval`,
`item/fileChange/requestApproval`, `item/permissions/requestApproval`, `item/tool/requestUserInput`,
`mcpServer/elicitation/request`, `item/tool/call` (dynamic tools), plus legacy `execCommandApproval` and
`applyPatchApproval`.

Notifications: `thread/started`, `thread/status/changed`, `thread/name/updated`, `thread/tokenUsage/updated`,
`turn/started`, `turn/completed`, `turn/diff/updated`, `turn/plan/updated`, `item/started`, `item/completed`,
`item/agentMessage/delta`, `item/reasoning/{summaryTextDelta,textDelta}`, `item/commandExecution/outputDelta`,
`item/fileChange/{outputDelta,patchUpdated}`, `item/mcpToolCall/progress`, `account/rateLimits/updated`,
`hook/started`, `hook/completed`, `warning`, `error`.

## What has no Codex counterpart (as far as the schema shows)

- **Messages between sessions** (`SendMessage`, `ListAgents`, idle subscriptions, held messages): not in the protocol.
  Parity has to be built in ccx (a message broker that injects text as a turn) rather than carried by the CLI.
- **Claude's inline `--settings` hooks** (`PreToolUse`, `UserPromptSubmit`, ...): Codex has `hooks/list` and
  `hook/started`, but how a host registers its own hooks per process is not in the schema. The conflict guard, build
  lock, output filter and read dedup need either Codex's own hook configuration or approval interception.
- **`cswap` accounts**: Codex has one ChatGPT login (`account/read`, `account/login/start`); no multi-account switch
  was found. Rate limits exist (`account/rateLimits/read`), so the usage meter can map.
- **`--resume-session-at`** (rewind to a message): `thread/fork`, `thread/revert` and `thread/turns/list` are candidates.
- **History files**: Codex keeps its own store (`~/.codex`, SQLite plus rollouts; `thread/list` and `thread/read` are
  the supported way to read it). ccx must not read `auth.json` there.
