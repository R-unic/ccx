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

Consequence: the guards can probably be carried by `-c hooks.*` on the spawn line, but each hook command has to be
written for Codex's payload, and the trust question decides whether it works at all. Open until one short live turn.
