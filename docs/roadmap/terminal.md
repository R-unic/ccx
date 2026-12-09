# M8: side terminal

M8.3 is planned, not started. A real terminal in a panel beside the chat, opened in the session's folder, that Claude
can read and write. M8.1 and M8.2 are built.

## Why

That request now means copying the command, switching windows, running it, copying the output and pasting it back. The
gain to prove is time per round trip, and less output sent (through `ccx-filter`).

## Behaviour

M8.0 to M8.2 (panel, Run button, sending the output) are built: [../design/terminal.md](../design/terminal.md). What is
left is Claude's own access.

**Claude's access**
- Two tools: `terminal_read` (recent output, whether a command is running, last exit code) and `terminal_write` (send a
  command or keys, then wait up to a timeout).
- Served by `ccx.exe mcp`, a stdio MCP server passed with `--mcp-config`, talking to the app over a per-session named
  pipe. A session only reaches its own terminal. `Terminal::tail_text` and `Terminal::write` already do the reading and
  writing.

## Safety

- (Built) The button is the consent for that block and its output. The command is the one on screen, and nothing runs or
  is sent without a click.
- Both tools go through the normal permission card. `terminal_write` is as powerful as Bash: the card shows the exact
  text, and ccx adds no allow rule of its own.
- The pipe admits only the current user and needs a per-session secret.
- The terminal may show secrets. Output leaves it only through the button or an allowed `terminal_read`.
- Hard rule 6 applies: no console flash, and the whole tree dies with the session.
- Off switches: `terminal` (panel and button, built) and `terminal_tools` (Claude's access).

## Steps

| Step | Scope | State |
|---|---|---|
| M8.0 | Spike ConPTY, `alacritty_terminal` under GPUI, and command-end detection in both shells | Done: [go](../findings/terminal-spike-2026-12-09.md) |
| M8.1 | The panel | Built, with mouse selection, mouse reporting and tests for a `y/N` prompt, a Python REPL and `less` paging. Idle CPU with the panel open: not checked |
| M8.2 | Run button and sending the output | Built, tested with the exact outgoing message for success, failure, send-now and a running turn |
| M8.3 | `terminal_read` and `terminal_write` | Planned. Done when: mock tests for the pipe and permissions; one real-CLI check; token cost of the tool definitions recorded |

Stop for review after M8.3.

## Code (M8.3)

- `ccx.exe mcp` subcommand, next to `hook` and `filter`; `ccx-session` adds the `--mcp-config` argument.
- Idle exit stops `claude`, not the shell (already so: the shell belongs to the slot, not the process).

## Limits

- Scrollback is capped at 2,000 lines (built). What is sent is filtered; the full output goes to a file named in the
  message (built).
- One repaint per frame at most, none while hidden or idle. Report memory and idle CPU against
  [the targets](../handoff.md).

## To verify

- No console window appears when `ccx.exe` (GUI subsystem) opens the pseudoconsole: looked at in screenshots only.
- Idle CPU and memory with the panel open, against [the targets](../handoff.md); the binary size and build time added by
  `alacritty_terminal`.
- Mouse reporting end to end: vim or tmux with `mouse on` in the panel, by hand (the byte encoding is tested; whether
  ConPTY forwards the sequences to the program is not).
- `--mcp-config` (listed in `claude --help`) in stream-json mode: that it adds to the user's MCP servers rather than
  replacing them, and how its permission requests arrive (M8.3).

## Not in M8

Tabs or several terminals per session, redirecting Claude's own Bash calls into the panel, and SSH.
