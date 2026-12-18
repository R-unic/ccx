# Codex live approvals, interrupt and mode change (2026-12-18)

How obtained: `cargo test -p ccx-session --test real_codex real_codex_approvals -- --ignored --nocapture` against `codex` 0.179.0 on
the ChatGPT login, model `gpt-6-luna`, folder `D:/ccx-probe/m15-live`, `CCX_LOG=trace` for the raw lines (inbound lines are
traced as `<-` since this run). Five turns in one session, plus two earlier runs that stopped at turn 1.

- **Allow works.** `item/commandExecution/requestApproval` arrives (`kind: command`, `itemId`, `command`); our `{"decision":"accept"}`
  is answered by `serverRequest/resolved`, the command runs and the turn ends `success`. Transcript card: `Bash`.
- **The first sandboxed command is slow.** After the approval, the first command of a fresh folder took about 54 s to produce its
  output (Windows sandbox setup; `windowsSandbox/readiness` already said `ready`). Two runs with a 90-120 s limit saw the model
  answer "still running" before the output came. Later commands in the same session were quick.
- **Deny ends the turn.** `{"decision":"decline"}` makes the command item complete without output and the turn finishes as
  `interrupted` (`turn/completed` status `interrupted`), with no follow-up message from the model. The earlier design note that
  `decline` lets the turn go on and the model see the refusal does not hold for this version.
- **Files are written through the shell.** Asked to create a file, Codex ran `Set-Content` through PowerShell (a `Bash` card
  with an approval); no `fileChange` item appeared, so the `Edit` card shape is still checked against the schema and the mock only.
- **Interrupt works.** `turn/interrupt` during a long no-tool answer ends the turn as `interrupted` within a second or two.
- **Mode change works.** `set_permission_mode(Plan)` before the next turn made it read-only: no approval was asked and the model
  reported that the filesystem is read-only; the file was not written.
- **Noise.** Each thread start logs failed `node_repl` and `cua_repl` MCP servers on stderr (`The system cannot find the path
  specified`); they come from the user's Codex config, not from ccx, and do not stop turns.
