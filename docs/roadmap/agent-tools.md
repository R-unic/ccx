# Agent tools: what is left (A-series)

**Gain:** less waiting for tests and work that does what it says, at about the same usage, for any agent at any effort
level.

The [test note and `ccx check`](../design/agent-tools.md) (A1, A2) and the
[commit check](../design/agent-tools.md#the-commit-check) (A3) are built. Drafted from
[trials with prototypes](../findings/agent-tools-2026-12-26.md) on Haiku 5.5 and Sonnet 5.6.

## Built, not proven or measured

- **The note** [reaches a real Claude](../findings/agent-tools-2026-12-26.md#the-note-with-a-real-claude) from both
  events. Not seen: whether an agent then commits past a flaky test as in the trials, and whether the `error` of a failed
  call mixes stderr into stdout without the rtk hook (when it does not, `cargo test` failures are named without their
  package).
- **`ccx check`** has not been run by a real agent.
- **ChatGPT** has not run `ccx check`.
- **A1 done when** `failed_runs.py` shows fewer responses and seconds before a commit with nothing edited, and no flaky
  verdict in two weeks turns out to be a real failure.
- **A2 done when** test time per turn falls in a real project and no failure gets through that the full run finds. In
  this repository the rule in `CLAUDE.md` still names the full run.
- **Other runners** (`dotnet test`, `go test`, pytest, jest) get neither tool.
- **The commit check** (A3) has run only against the mock: not with a real Claude (its `--effort high` on Haiku, the
  time a check takes on a large diff) or `codex exec`. **A3 done when** over 50 checked commits at least half of the
  flags lead to a commit; its panel counts that. Also open: whether sending by itself is better than asking, and
  whether a better `commit_check_model` finds more than Haiku.

## Planned, in build order

| # | Tool | What it does | Improves | Evidence so far | Done when |
|---|---|---|---|---|---|
| A2b | **`ccx check --behind`** | Lets the agent commit once the affected tests pass. The full run follows on a clean copy, and a failure goes back to that session. ccx holds pushes until it is green | Speed | Not tried. Upper limit: 7.6 h of 114 h (6.7 %) went into last full runs that passed | A spike shows the second build folder stays warm at an acceptable disk size, then turns end sooner and every failure is fixed before a push |
| A4 | **`ccx ask "question"`** (opt-in) | A small helper reads the code and answers with file and line, so the main session's context stays small | Usage only | 37 to 43 % cheaper per question in a 141K-token session, equally right, but about 20 s slower | Measured with Opus at high effort; dropped if it is still slower and usage is not short |

A4 pays for A1 to A3 in usage, if that is ever needed; the others cost next to nothing.

## What the trials say about building them

- **Do not count on an agent choosing a tool.** With `check` only described in the system prompt, agents ran the command
  that `CLAUDE.md` names. Either ccx acts by itself (as the commit check does), or the project's rule names the tool.
- **A note in a tool result states facts; it gives no orders.** Orders were distrusted or followed too literally. What
  the facts mean goes into the system prompt that ccx adds.
- **One shell command for both agents.** Claude has hooks; whether Codex passes on what `postToolUse` prints is
  untested. The commit check avoids the question by running in the app.

## How each fits what exists

- **A2b** relaxes "never commit failing work", so it is off until the owner turns it on for a project.
- **A4** is the shell form of bulk reading in a sub-agent (M10.4) on a small model (V2.4).

Each gets an off switch and its own usage lines in the ledger.
[Ideas that were counted and dropped](../findings/agent-tools-2026-12-26.md#not-worth-a-tool) are in the finding.
