# M8: side terminal

Planned, not started. A real terminal in a panel beside the chat, opened in the session's folder, that Claude can read
and write. When Claude says "run this and send me the output", one click does both.

## Why

That request now means copying the command, switching windows, running it, copying the output and pasting it back. The
gain to prove is time per round trip, and less output sent (through `ccx-filter`).

## Behaviour

**Panel**
- Toggled by a button and a shortcut, resizable, on the right.
- Starts in the session's folder with the session's environment variables. WSL folders get a shell in the distro.
- One persistent shell per session, started on first open, so `cd` and variables carry over. It survives closing the
  panel and switching sessions, and ends with the session or the app.
- PowerShell by default, Git Bash by setting. Colours, key input, resize and full-screen programs work.

**Run button**
- Shell code blocks in Claude's replies (`bash`, `sh`, `powershell`, `pwsh`, `cmd`) get **Run in terminal**.
- It opens the panel, runs the block, and when it finishes sends Claude the command, exit code and filtered output. If
  a turn is running, the message is queued.
- A block for another shell, or of several lines, runs from a temporary script, so it has one end and one exit code.
- While it runs, the button offers **Send output now** (servers, watchers, anything that never ends) and **Don't send**.
  Interactive prompts are answered in the panel as usual.

**Claude's access**
- Two tools: `terminal_read` (recent output, whether a command is running, last exit code) and `terminal_write` (send a
  command or keys, then wait up to a timeout).
- Served by `ccx.exe mcp`, a stdio MCP server passed with `--mcp-config`, talking to the app over a per-session named
  pipe. A session only reaches its own terminal.

## Safety

- The button is the consent for that block and its output. The command is the one on screen, and nothing runs or is sent
  without a click.
- Both tools go through the normal permission card. `terminal_write` is as powerful as Bash: the card shows the exact
  text, and ccx adds no allow rule of its own.
- The pipe admits only the current user and needs a per-session secret.
- The terminal may show secrets. Output leaves it only through the button or an allowed `terminal_read`.
- Hard rule 6 applies: no console flash, and the whole tree dies with the session.
- Off switches: `terminal` (panel and button) and `terminal_tools` (Claude's access).

## Steps

Stop for review after each step that ships.

| Step | Scope | Done when |
|---|---|---|
| M8.0 | Spike ConPTY, `alacritty_terminal` under GPUI, and command-end detection in both shells | Go or no-go recorded in `findings/` |
| M8.1 | The panel | A REPL, a `y/N` prompt and `git log` paging work; idle CPU unchanged |
| M8.2 | Run button and sending the output | Tests show the exact outgoing message for success, failure, send-now and a running turn |
| M8.3 | `terminal_read` and `terminal_write` | Mock tests for the pipe and permissions; one real-CLI check; token cost of the tool definitions recorded |

M8.2 alone covers "run this and send me the output". M8.3 is for Claude driving the terminal itself, such as checking
a dev server you started or answering a prompt.

## Code

- New crate `ccx-term`: PTY, grid (`alacritty_terminal`), command tracking, output buffer. No GPUI.
- `crates/ccx-app/src/chat/terminal.rs`: the panel. It sits beside the context panel (`chat/panel.rs`).
- `md_view.rs` / `chat/rows.rs`: the button. `chat/outbox.rs`: queueing the result.
- `ccx.exe mcp` subcommand, next to `hook` and `filter`; `ccx-session` adds the `--mcp-config` argument.
- `LiveSession` / `swap_live!`: the terminal travels with its session. Idle exit stops `claude`, not the shell.

## Limits

- Scrollback capped (start at 2,000 lines). What is sent is filtered and capped; the full output goes to a file named
  in the message.
- One repaint per frame at most, none while hidden or idle. Report memory and idle CPU against
  [the targets](../handoff.md).

## To verify in the M8.0 spike

- ConPTY from a GUI-subsystem process shows no window. It needs its own `CreateProcessW` call (std `Command` cannot set
  the pseudoconsole attribute on stable), may not tolerate `CREATE_NO_WINDOW`, and should join the kill-on-close job
  before it starts.
- Knowing when a command ends and its exit code: prompt markers (OSC 133) injected into PowerShell 5.1 and Git Bash
  without breaking the user's profile.
- `alacritty_terminal`: Windows behaviour, build time and binary size. It is pure Rust, so hard rule 1 holds.
- Key routing: `escape`, `ctrl-c`, `ctrl-l`, `ctrl-b`, `tab` and `shift-tab` are bound globally; a focused terminal
  needs its own key context.
- `--mcp-config` (listed in `claude --help`) in stream-json mode: that it adds to the user's MCP servers rather than
  replacing them, and how its permission requests arrive.

## Not in M8

Tabs or several terminals per session, redirecting Claude's own Bash calls into the panel, and SSH.
