# M8.0 spike: ConPTY, `alacritty_terminal` and finding where a command ends

Verified 2026-12-09 with the tests in `crates/ccx-term` (`cargo test -p ccx-term`, run eight times in a row, no
flakes after the fix noted below) against Windows PowerShell 5.1 and Git for Windows' bash. **Go.**

## Findings

- `alacritty_terminal` 0.26 is pure Rust and brings its own ConPTY code (`tty::new`), so it needs no extra `CreateProcessW`
  work from us. It loads `conpty.dll` if one is next to the exe and falls back to the system one. Hard rule 1 holds.
- The shell's pid is available from `Pty::child_watcher().pid()`. Assigning it to a kill-on-close Job Object right after
  the start works (`JobObject::assign_pid`), and dropping the `Terminal` ends the shell (`dropping_ends_the_shell_tree`).
- **`alacritty_terminal` ignores OSC 133** (prompt markers): the parser has no handler for it, so the plan to read command
  ends from prompt markers does not work without replacing its event loop. What works instead:
  - A helper function (`ccxrun`) is defined when the shell starts (`-Command` for PowerShell, `--rcfile` for bash). Its
    call is the only thing typed for a run: `ccxrun 3`. It runs a temporary script, writes the exit code to a file and
    prints a hidden (SGR 8) end marker line.
  - The output is the grid text between the echoed call and the marker. It needs no knowledge of the prompt, which is
    multi-line in Git Bash. The marker leaves one blank line before the next prompt.
  - A first version cut the output at the cursor line when the exit-code file appeared; that included the two prompt
    lines of Git Bash. A second took the first output line from the cursor position when the run started, which was
    one line off when the previous prompt was still redrawing (1 run in 6). Both were replaced by searching for the
    echoed call and the marker.
- PowerShell exit code: `$LASTEXITCODE` is reset before the script, then used if non-zero, else `$?`. A script whose
  native command failed and which then ran a cmdlet that succeeded still reports the failure.
- A `bash` block runs in a PowerShell terminal through Git Bash and the other way round; `exit 3` in the block
  gives exit code 3. State (`$global:` variables, current directory) persists between runs in the same shell
  (`shell_state_persists_between_runs`).

## Not yet checked

- That no console window appears when `ccx.exe` (GUI subsystem) opens the pseudoconsole. The unit tests run from a console.
- Key routing against the global key bindings, and idle CPU with the panel open: M8.1.
- `--mcp-config` behaviour in stream-json mode: M8.3.
- Binary size and build time added by `alacritty_terminal`: measured with the panel.
