# Agents (M15, foundation built)

ccx drives one coding agent per session. `Claude` (the `claude` CLI) is the original and the only one with a driver.
`Codex` (OpenAI's CLI, signed in with a ChatGPT account, shown as "ChatGPT") is registered but cannot start a session
yet: see [roadmap/agents.md](../roadmap/agents.md). What the protocol offers is in
[findings/codex-protocol.md](../findings/codex-protocol.md).

## What exists

- **`ccx_session::Agent`** (`agent.rs`): `Claude` | `Codex`, with `name()` (what replies are attributed to: "Claude",
  "ChatGPT"), `product()` ("Claude Code", "Codex"), `cli()` (`claude`, `codex`), `key()` (the settings value) and
  `capabilities()`.
- **`Capabilities`**: `driver`, `hooks`, `native_messaging`, `cswap_accounts`, `permission_prompts`, `resume_at`,
  `cli_worktree`, `remote_control`. A feature whose flag is off for an agent is to be hidden or disabled for its
  sessions rather than fail when used. Today only the flags themselves exist; nothing reads them but `driver`.
- **`SessionConfig::agent`** (default `Claude`). `Session::start` returns an `Unsupported` error for an agent without a
  driver, so a Codex setting can never spawn the wrong binary with Claude's flags.
- **Setting `agent`** (`"claude"` or `"codex"`, default `claude`): the agent new sessions use. It decides what is
  spawned, so a hand or Claude edit while ccx runs is refused like `env` (see `refuse_gated`) and it is read at startup.
  There is no switch in Settings until a second agent can run.
- **Wording.** Settings text that is about the agent in general uses the tokens `{agent}`, `{product}` and `{cli}`,
  expanded by `ccx_session::agent::expand` for the active agent when a row, heading or search is rendered
  (`settings_view.rs`). Text about a thing only Claude has stays literal: `CLAUDE.md`, `~/.claude/...`, the claude.ai
  connectors, `cswap`, and the legal notice (which now also names OpenAI's trademarks).

## Rules for later work

- Replies are attributed to `agent.name()`, never to ccx (hard rule 10 in [handoff.md](../handoff.md)).
- New UI text that says "Claude" in the sense of "the agent" uses the tokens. A grep for `Claude` in `crates/ccx-app`
  strings is the checklist; what is left is either Claude-only by nature or not yet converted (transcript rows, chips,
  tips, workflows, retro prompts).
- Agent-specific code lives behind the `Agent` value or in a driver, not in `if cfg` branches in the UI.
