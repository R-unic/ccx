# M8: inline terminal

Planned, not started. Run a command yourself inside the chat, see it as a card in the transcript, and hand its output
to Claude only if you want to.

## Why

Running `git status`, a test or a build now means switching to another window, or asking Claude and paying for a model
turn. The gain to prove is **whole turns removed**, plus less output sent when it is shared (through `ccx-filter`).

## Behaviour

- `!command` in the composer runs it in the session's folder, with the session's environment variables. WSL folders
  run inside the distro (`ccx_proc::wsl::wrap`).
- The card shows the command, live output, exit code and duration, with Stop, Copy, Rerun and **Add to message**.
- Output never reaches the model by itself (the terminal CLI's `!` adds it to context; ccx asks first, to save tokens).
  Add to message attaches a removable chip holding the command, exit code and filtered output, so it can be read before
  it is sent.
- Shell: PowerShell by default, Git Bash by setting. Each command gets a fresh shell, so `cd` does not carry over.
- Commands run whether or not Claude is mid-turn, and do not start or wake a `claude` process.
- Cards belong to their session and survive switching. They are not saved: ccx never writes the history file, so after
  a restart or hot reload only output that was sent to Claude remains.

## Safety

- Only text typed and submitted in the composer runs. Queued messages, the prompt library, workflows, Remote Control
  prompts and anything from the model are never read as commands.
- No permission card, because the user typed the command. Claude gets no tool or channel to write to the terminal.
- Hard rule 6 applies: no console flash, and the whole tree dies on Stop, session close and app exit.
- Off switch: `inline_terminal`. When off, `!` is ordinary text.

## Steps

Stop for review after each step that ships.

| Step | Scope | Done when |
|---|---|---|
| M8.0 | Baseline and spike. Count recorded turns that only ran a command the user asked for. Spike ConPTY and `alacritty_terminal` under GPUI | Figures in `findings/measurements.md`; go or no-go on M8.3 |
| M8.1 | Run cards over pipes, using `spawn_hidden`: streaming output, ANSI stripped, `\r` progress collapsed, Stop, `!` mode shown in the composer | Tests cover run, exit code, tree kill, output cap, and every non-typed source staying text |
| M8.2 | Add to message through `ccx-filter`, full output kept on disk, bytes saved recorded in the ledger | Test shows the exact outgoing message |
| M8.3 | Interactive cards: ConPTY and a terminal grid, colours, key input, resize, full-screen programs | A REPL, a `y/N` prompt and `git log` paging work; idle CPU unchanged |

M8.1 and M8.2 deliver the turn saving and need no new dependency. M8.3 carries the risk and only replaces the runner
and output view.

## Code

- New crate `ccx-term`: runner, output buffer, later the PTY and grid. No GPUI, so it is testable alone.
- `crates/ccx-app/src/chat/terminal.rs`: the card.
- `chat/session_ctl.rs` (`submit`) and the composer: detect `!` at the keystroke path only.
- `ccx-session` transcript: a local row type that history reload and rewind ignore.
- `LiveSession` / `swap_live!`: running commands travel with their session. Idle exit must not drop them.

## Limits

- Output buffer capped (start at 2,000 lines or 256 KB in memory, as `bg_output.rs` does); full output goes to disk and
  is cleaned up with the filter's files.
- One repaint per frame at most, and none while idle.
- Report memory and idle CPU with a long-running command against [the targets](../handoff.md).

## To verify in the M8.0 spike

- ConPTY from a GUI-subsystem process shows no window. It needs its own `CreateProcessW` call (std `Command` cannot set
  the pseudoconsole attribute on stable), and may not tolerate `CREATE_NO_WINDOW`.
- The process can be put in the kill-on-close job before it starts (`CREATE_SUSPENDED`).
- `alacritty_terminal`: Windows behaviour, added build time and binary size. It is pure Rust, so hard rule 1 holds.
- Key routing: `escape`, `ctrl-c`, `ctrl-l`, `ctrl-b`, `tab` and `shift-tab` are bound globally, and a focused terminal
  needs its own key context to receive them.

## Not in M8

A docked terminal panel, tabs, persistent shell sessions, terminals for Claude's own Bash calls, and SSH.
