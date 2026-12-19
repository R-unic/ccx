# Codex calls `send_message` through `ccx mcp peers` (2026-12-19)

How obtained: `cargo test -p ccx-app --test real_codex_peers -- --ignored --nocapture`, codex 0.179.0 on the ChatGPT login
(free plan), model `gpt-6-luna`, one turn, about 6 s once built. The broker side was a loopback stand-in that recorded the
call and answered `delivered`; the MCP server was the real `ccx.exe mcp peers`, given to Codex as `-c mcp_servers.ccx-peers=...`.

- Codex started the server (`mcpServer/startupStatus/updated` `ready`), the model called `send_message` with the arguments it was
  asked for, and the call reached the broker with the session's secret.
- **Bug found and fixed.** Codex asks before an MCP tool runs with a server request `mcpServer/elicitation/request`
  (`params._meta.codex_approval_kind` = `mcp_tool_call`, `tool_name`, `tool_params`, `persist` = `["session","always"]`,
  `message`), not with one of the `item/*/requestApproval` methods. ccx did not map it, so no card showed and the turn
  waited until the test's 120 s timeout. It is now a permission card named `mcp__<server>__<tool>`; the answer is
  `{"action":"accept"|"decline"}`, plus `_meta.persist = "session"` for "allow for this session" (the persist reply is built from the
  schema, not yet tried live). Other elicitation forms get `cancel`, so a turn never waits on a form ccx cannot show.
- Not covered: a real ccx window with two sessions (broker, held-message cards, idle subscriptions) on a live Codex turn, and a
  retro started from the app's own buttons.
