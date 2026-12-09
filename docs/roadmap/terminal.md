# M8: side terminal

M8.0 to M8.3 are built ([design](../design/terminal.md)). What is left here is what has not been checked against the
real thing.

## Why

That request used to mean copying the command, switching windows, running it, copying the output and pasting it back.
The gain to prove is time per round trip, and less output sent (through `ccx-filter`). Neither is measured yet.

## Steps

| Step | Scope | State |
|---|---|---|
| M8.0 | Spike ConPTY, `alacritty_terminal` under GPUI, and command-end detection in both shells | Done: [go](../findings/terminal-spike-2026-12-09.md) |
| M8.1 | The panel | Built, with mouse selection, mouse reporting and tests for a `y/N` prompt, a Python REPL and `less` paging. Idle CPU with the panel open: not checked |
| M8.2 | Run button and sending the output | Built, tested with the exact outgoing message for success, failure, send-now and a running turn |
| M8.3 | `terminal_read` and `terminal_write` | Built and tested with mocks, a real shell and the real `ccx mcp` process; run against a real `claude` with a stand-in app ([findings](../findings/terminal-mcp-real-claude-2026-12-09.md)). **Not done until:** the same through the ccx window (below) and the token cost of the definitions is recorded from a real request |

Stop for review after M8.3.

## To verify

- **M8.3 through the ccx window.** The real-`claude` check ([findings](../findings/terminal-mcp-real-claude-2026-12-09.md))
  used a stand-in for the app. Still to see by hand, with a real `claude` (spends tokens; needs the owner's OK and a stated
  account): the permission card for `mcp__ccx-terminal__terminal_write` showing the exact command, Allow running it in
  the shell, the panel opening, and `terminal_read` returning the screen. The missing "Always allow" button is covered
  only by a test of the rule (`is_write_tool`); the card itself was not rendered in a test.
- **Token cost of the definitions.** About 920 bytes, roughly 230 tokens by the four-bytes-per-token rule (an estimate).
  The CLI defers MCP tool schemas behind `ToolSearch`, so the real per-request figure may be lower and a first use costs
  an extra call. Read both from a request's usage with the tools on and off, then decide whether `terminal_tools` should
  stay off by default. No gain is claimed until a round trip is timed against the copy-and-paste route.
- **Bash blocks and Ctrl+C.** A PowerShell block interrupted with Ctrl+C reports exit code 130; a Bash block's run stays
  tracked, so a `terminal_write` command ends only at its timeout. A `trap` in the Git Bash helper would end it, but
  bash keeps running a sourced script after the trap, so it needs a different shape.
- **A `terminal_write` command is not shown as typed.** The panel shows the helper call (`ccxrun 3`); the text was on
  the permission card. Show the command in the panel too if that proves confusing.
- No console window appears when `ccx.exe` (GUI subsystem) opens the pseudoconsole: looked at in screenshots only.
- Idle CPU and memory with the panel open, against [the targets](../handoff.md); the binary size and build time added by
  `alacritty_terminal`.
- Mouse reporting end to end: vim or tmux with `mouse on` in the panel, by hand (the byte encoding is tested; whether
  ConPTY forwards the sequences to the program is not).
- Ctrl+C in the panel when ccx is started normally: the tests clear a disabled-Ctrl+C flag their launcher passes down
  ([finding](../findings/terminal-ctrl-c-2026-12-09.md)); by hand it was not tried.

## Not in M8

Tabs or several terminals per session, redirecting Claude's own Bash calls into the panel, and SSH.
