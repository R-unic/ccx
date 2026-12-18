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

## Model list and local models (built 2026-12-18)

- **Picker.** The composer's model list is grouped: *Claude* (the fixed list), *GPT* (one disabled row: the Codex driver does
  not exist yet) and *Local*. *Local* lists only what Ollama has installed (`GET /api/tags`, embedding models left out). It is
  asked when the list opens, never in the background (`local_models.rs`); a closed port shows "Ollama is not running" with the
  start command, an empty install shows how to pull one.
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

## Rules for later work

- Replies are attributed to `agent.name()`, never to ccx (hard rule 10 in [handoff.md](../handoff.md)).
- New UI text that says "Claude" in the sense of "the agent" uses the tokens. A grep for `Claude` in `crates/ccx-app`
  strings is the checklist; what is left is either Claude-only by nature or not yet converted (transcript rows, chips,
  tips, workflows, retro prompts).
- Agent-specific code lives behind the `Agent` value or in a driver, not in `if cfg` branches in the UI.
