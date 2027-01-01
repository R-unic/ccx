# Side terminal (M8.0 to M8.3)

Built. Claude's own access (M8.3, `terminal_tools`) is tested against mocks, a real shell and the real `ccx mcp`
process, and was run against a real `claude` with a stand-in for the app ([findings](../findings/terminal-mcp-real-claude-2026-12-09.md));
the full path through the ccx window is not checked yet: see [../roadmap/terminal.md](../roadmap/terminal.md).
The spike's results are in [../findings/terminal-spike-2026-12-09.md](../findings/terminal-spike-2026-12-09.md).

## What it does

- **Panel.** Ctrl+\`, the `>_` button in the header, or Run on a code block opens a terminal on the right, between the
  chat column and the context panel. It is resizable (`terminal_w`) and gives way to the chat column before the chat
  column gives way to it. The header has a New shell and a hide button. A plan waiting for review takes the panel's
  place until it is answered.
- **One shell per session.** Started on first open in the session's folder with the session's folder variables.
  Windows PowerShell by default, Git for Windows' bash with the "Terminal uses Git Bash" setting, a shell in the distro
  for a WSL folder. It survives hiding the panel and switching sessions and ends with its session (or New shell).
  Closing ccx ends every shell's process tree (Job Object, kill on close).
- **A real terminal.** `alacritty_terminal` runs the grid inside a ConPTY pseudoconsole: colours (16, 256 and 24-bit),
  bold, italic, underline, resize with the panel, scrollback (2,000 lines, mouse wheel), bracketed paste (Ctrl+V,
  Shift+Insert), full-screen programs (the wheel sends arrow keys there). Keys the app binds globally but a shell
  uses (Esc, Ctrl+B, Ctrl+C, Ctrl+L, Ctrl+N, Ctrl+J, Ctrl+K, Ctrl+W, Shift+Tab) go to the shell while it has focus; Ctrl+\`
  hides the panel and returns to the message box.
- **Follows your theme.** The grid sits in a rounded card on the code background. Its 16 ANSI colours come from the
  active theme (red, green and yellow from the status colours, blue from the link colour, magenta and cyan from the
  syntax colours; any that would be hard to read on the background are pulled toward the text colour), the cursor and
  the focused border use the accent, and selected cells use the theme's selection colour. Changing the theme repaints
  it at once.
- **Mouse.** Drag to select, double click for a word, triple click for a line; Ctrl+Shift+C (or Ctrl+C while text is
  selected) copies, right click copies a selection or pastes when nothing is selected, middle click pastes. Dragging
  past the top or bottom edge scrolls. A program that turns on mouse reporting (vim, tmux, htop; X10 and SGR forms,
  click, drag and motion) gets clicks, drags and the wheel instead; hold Shift to select anyway. A thumb on the right
  edge and an **↓ Latest** button show while scrolled back; Shift+PageUp/PageDown/Home/End move through the scrollback.
- **Prompts, REPLs and pagers.** Programs that read the terminal work as in any terminal: `Read-Host` and `y/N`
  prompts, the Python REPL, and `less` (which `git log` uses) on the alternate screen, where Space, PageUp/PageDown and
  `q` reach it and the wheel acts as the arrow keys. All three are covered by tests that run them in a real shell.
- **Run button.** Code blocks in replies tagged `bash`, `sh`, `shell`, `zsh`, `console`, `powershell`, `pwsh`, `ps1`,
  `cmd` or `bat` get **Run**. It opens the panel, types the block into the session's shell and shows **Send output
  now** and **Don't send** under the terminal. When the block ends, Claude gets one message:

  ````
  I ran this in the terminal. It finished with exit code 0:

  ```powershell
  <the block>
  ```

  Output:

  ```
  <filtered output>
  ```
  ````

  A failing block says `It failed with exit code N:`, an empty output says `It printed nothing.`, **Send output now**
  says `it is still running. The output so far:` and leaves the command running. If a turn is running (or a queue is
  paused) the message waits in the queue like a typed one; otherwise it is sent at once.
- **Filtering.** The output goes through `ccx-filter` with the filter for the block's command when it is one line
  (`git status`, `cargo test`, ...), else the generic one. When the filter dropped something with information in it, the
  unfiltered text is saved under `%APPDATA%\ccx\tee` and the message names the file.
- **Consent.** Nothing runs or is sent without a click on Run. Only one block runs at a time.
- **Off switch.** Settings > Code > Side terminal removes the panel, the header button and the Run buttons.

## Claude's access (M8.3)

Settings > Code > **Claude may use the terminal** (`terminal_tools`, off by default, new sessions) gives a session two
MCP tools for its own shell. The CLI lists them as `mcp__ccx-terminal__terminal_read` and
`mcp__ccx-terminal__terminal_write`.

- **`terminal_read`** (`lines`, default 40, at most 500): `running: yes|no`, `last exit code: N|none yet`, then the
  recent screen and scrollback, filtered like the Run button's output. "Running" and the exit code cover commands that
  were started by Run or by `terminal_write`'s `command`; typed keys are not tracked.
- **`terminal_write`**: either `command`, or any of `keys`, `enter` and `interrupt`, plus `timeout_secs` (default 30, at
  most 300).
  - `command` runs through the same tracked run as the Run button, so the answer has the exact exit code and the
    filtered output (`exit code: 0`, or `exit code: N (failed)`, then the output). One run at a time: while the user's
    block or an earlier command runs, the answer says so and what to do. When the wait ends first the command keeps
    running, is no longer tracked (its exit code will not be reported) and the answer says how to check it or
    interrupt it. A PowerShell run interrupted with Ctrl+C reports exit code 130 (a `finally` in the helper writes it).
  - `keys` is typed literally, for a prompt or a running program: a backslash is a backslash, so Enter and Ctrl+C are the
    booleans `enter` and `interrupt` (Ctrl+C first, then the text, then Enter). A real `claude` wrote `y\r` when the
    definition said `\r` was Enter, which typed a backslash and an r. The answer is the last 40 lines once the output has
    been quiet for half a second after printing something (or two seconds if it printed nothing, or the timeout).
  - In a WSL shell only the typing form works: a command's end cannot be tracked there.
- **Shown, not hidden.** A call that types opens the terminal panel. A command appears in it as the helper call
  (`ccxrun 3`); the exact text was on the permission card before it ran.
- **Never starts a shell.** With no shell in the session, or after it ended, the call is refused with what to ask the
  user to do. The user opening the panel is the consent to have a shell at all.
- **Permissions.** Both tools go through the CLI's normal permission card; ccx adds no allow rule. The card does not
  offer **Always allow in this folder** for `terminal_write` (for an MCP tool that rule covers any input, here any
  command, for good), nor the "allow it" offer after an auto-mode denial. The CLI's own per-session choice is
  unchanged. The setting is also checked on every call, so turning it off stops a session that already has the tools.
- **Transport.** `ccx.exe mcp` is a stdio MCP server the CLI starts from an inline `--mcp-config` (added to the user's
  own servers; `--strict-mcp-config` is not passed). It holds no state: each call goes over loopback TCP to the app. The
  port and a secret `<app token>.<session id>` reach it through its environment, not a file. The listener starts when the
  first session with the tools spawns; a connection without the right token is dropped unanswered, and the session id in
  the secret means a session's server can only reach that session's shell. A call for a closed session is refused. The
  config is not passed into a WSL distro.
- **Cost.** The two definitions are about 920 bytes (`ccx mcp` answering `tools/list`), roughly 230 tokens by the
  usual four bytes per token: an estimate, not a tokenizer count. The CLI defers MCP tool schemas behind a `ToolSearch`
  step (seen with CLI 2.1.340), so the per-request cost may be lower and a first use costs one more tool call; neither is
  measured. Until it is, the switch stays off by default.

The roadmap planned a named pipe; loopback TCP with a secret was used instead because the new-session hook
([sessions](sessions.md)) already works that way and it needs no new Win32 code. Any local process can connect, but
without the token it gets nothing.

## How a run is tracked

`alacritty_terminal` ignores shell prompt markers, so ccx defines a `ccxrun` function when it starts the shell. Run
writes the block to a temporary script and types only `ccxrun <n>`. The function runs the script (a PowerShell block
in the shell's own scope, so `cd` and variables persist), writes the exit code to a file and prints a hidden marker
line. The output is the grid text between the echoed call and the marker; the marker is found even when a prompt
prints several lines. Blocks for the other shell run through it: bash from PowerShell through Git Bash,
PowerShell and cmd blocks from bash.

- A PowerShell block's exit code follows its last statement: a native command that failed earlier does not fail a
  block that ended well, and a failing last command reports its own code (1 for a cmdlet).
- A block interrupted with Ctrl+C ends with exit code 130, and a terminating error (`throw`) with 1 and the error in the
  output; before, either left the run tracked forever. (Bash blocks interrupted with Ctrl+C are not reported as ended.)
- `exit` in a block ends the shell.
- Output is read from the 2,000-line scrollback, so a longer run keeps its last 2,000 lines.

## Code

`crates/ccx-term` (no GPUI: ConPTY, grid, `Screen` snapshots, key encoding, run tracking),
`crates/ccx-app/src/term_view.rs` (the panel view), `chat/terminal.rs` (per-session slot, Run, delivery),
`term_msg.rs` (the message), `md_view.rs` (the button), `term_mcp.rs` (the `ccx mcp` server, the listener and the
argument checks), `chat/terminal_mcp.rs` (answering calls from the session's shell), `ccx-session` `mcp_config`.

## Not built

Several terminals per session, redirecting Claude's own Bash calls into the panel, SSH. Mouse reporting to programs
under ConPTY is built from the protocol and tested as bytes only; no program that turns it on has been tried by hand.
