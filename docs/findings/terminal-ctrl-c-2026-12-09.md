# Ctrl+C in the side terminal, 2026-12-09

Found while testing M8.3 (`terminal_write` keys `\u0003`). Checked with `ccx-term` tests on Windows 11, PowerShell 5.1.

## Facts

- **A child inherits "ignore Ctrl+C".** Under the test run the byte `3` written to the pseudoconsole did nothing: a
  command typed at the prompt (`Start-Sleep 60`) was still sleeping 3 s later, and a tracked run was still sleeping
  4 s later, with no `^C` and no new prompt. The same happened when the test was started from Git Bash and from
  PowerShell. After `SetConsoleCtrlHandler(NULL, FALSE)` in the test process, before the shell was spawned, the same
  byte brought the prompt back both times. So the shell inherited a disabled Ctrl+C from the tool that launched the
  tests. `alacritty_terminal` 0.26.0's ConPTY code does not set `CREATE_NEW_PROCESS_GROUP`.
- **What this does not show.** Nothing was run from a normally launched `ccx.exe`, so Ctrl+C in the panel by hand is not
  checked. Anything that starts ccx with Ctrl+C disabled (a scheduled task, a service-like launcher) would pass the
  same flag to every shell in the panel.
- **A tracked PowerShell run never ended after Ctrl+C.** The helper wrote its done file and end marker only after the
  block returned, so an interrupted block stayed "running" until the user chose Don't send (or a tool call timed out).
  Fixed with a `try`/`finally`: the interrupted run now reports exit code 130, a `throw` reports 1 with the error text.
  Tests: `ctrl_c_ends_a_running_command_and_the_shell_takes_the_next`, `a_terminating_error_ends_the_run_with_exit_1`.
- **Tool definition size.** `ccx mcp` answering `tools/list` for the two M8.3 tools: 979 bytes including the JSON-RPC
  envelope, about 920 without it. The token count is an estimate (four bytes per token), not a tokenizer result.

## How it was obtained

`cargo test -p ccx-term` with temporary probes that printed the screen after the keystroke, then the flag cleared in
the test. The size: `printf` of an `initialize`, `tools/list` and `tools/call` request into
`CCX_MCP_PORT=1 CCX_MCP_SECRET=x ccx.exe mcp` and `wc -c` of the second reply line.
