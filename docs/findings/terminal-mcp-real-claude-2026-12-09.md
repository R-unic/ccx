# M8.3 terminal tools against a real `claude`, 2026-12-09

Real `claude` 2.1.340 on the active account, model Haiku, stream-json with `--permission-prompt-tool stdio`, two turns
per run, run twice (four turns in all). Script: `tools/spike_terminal_mcp.py`. The app was a stand-in: a loopback
listener speaking the same line protocol as `term_mcp.rs`, answering with canned text. The real `ccx.exe mcp` process was
the server the CLI started. The ccx window, its permission card and the shell were not part of this check.

## Facts

- **`--mcp-config` adds to the user's servers.** The `init` event listed `ccx-terminal` (`status: connected`, `source:
  dynamic`) beside the account's own claude.ai server; nothing was dropped. `--strict-mcp-config` was not passed.
- **Tool names.** `mcp__ccx-terminal__terminal_read` and `mcp__ccx-terminal__terminal_write`, as the design assumed.
- **The permission request arrives as `can_use_tool`** with the tool name and the exact input (`{"command":"echo
  hello-from-ccx"}`), plus one `permission_suggestions` entry. Answering with an allow and the same `updatedInput` ran it.
- **The CLI defers MCP tool schemas.** Before the first use Claude called `ToolSearch` with `select:mcp__ccx-terminal__terminal_write`,
  then the tool. So the first use costs an extra tool call, and the definitions may not be in every request as assumed;
  by how much was not measured (the usage numbers cannot separate it).
- **Claude passed the argument names the definitions give** (`command`, `keys`, `enter`) and chose `keys` for a
  waiting prompt, not `command`.
- **A defect found and fixed.** With the first definition ("`\r` is Enter"), Claude sent `keys: "y\\r"`: a literal
  backslash and the letter r, which a terminal would type as three characters and never press Enter. Escape decoding was
  rejected (a Windows path such as `C:\new` contains `\n`). `keys` is now literal text with separate `enter` and
  `interrupt` booleans. Rerun: Claude sent `{"keys":"y","enter":true}`, and the stand-in saw it.
- Both runs used about 6 to 7 s wall time for two turns.

## Not covered

- The ccx window: that its permission card shows the command, that Allow runs it in the shell, and that the panel opens.
- Whether `ToolSearch` deferral lowers the per-request cost of the two definitions, and what it adds to a first use.
- Models other than Haiku, and a long session where the tools are used many times.
