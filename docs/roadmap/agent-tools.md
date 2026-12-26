# Agent tools: a small list (A-series, planned)

**Gain:** less waiting for tests and work that does what it says, at about the same usage, for any agent at any effort
level.

Drafted from [trials with prototypes](../findings/agent-tools-2026-12-26.md) on Haiku 5.5 and Sonnet 5.6. Nothing here is
built. In build order:

| # | Tool | What it does | Improves | Evidence so far | Done when |
|---|---|---|---|---|---|
| A1 | **Test note** (automatic) | After a failed test run, ccx runs the failing tests again, each alone, and adds which are flaky, which are real, and whether their crate depends on a changed one | Speed, finished work | When a flaky test fails: about 40 % less time, 13 to 27 % less usage; Haiku committed 10 of 10 instead of 3 of 11. That happens in a third of long failed runs, so about 1 % of all time | `failed_runs.py` shows fewer responses and seconds before a commit with nothing edited, and no flaky verdict in two weeks turns out to be a real failure |
| A2 | **`ccx check`** | Tests what the uncommitted files can affect, prints only real failures with their source lines, answers at once when nothing changed since a green run | Speed | 26 s against 100 s on a toy whose slow tests are elsewhere. In this repository about a fifth of the test time | Test time per turn falls in a real project, and no failure gets through that the full run finds |
| A2b | **`ccx check --behind`** | Lets the agent commit once the affected tests pass. The full run follows on a clean copy, and a failure goes back to that session. ccx holds pushes until it is green | Speed | Not tried. Upper limit: 7.6 h of 114 h (6.7 %) went into last full runs that passed | A spike shows the second build folder stays warm at an acceptable disk size, then turns end sooner and every failure is fixed before a push |
| A3 | **`ccx claims`** (automatic once turned on) | At the end of a turn that committed, a small model compares the request and the commit messages with the diff, and speaks up only if something is not there | Quality | Right in 4 of 6 flags over 41 shipped commits; about $0.001 and 6 to 9 s each. Rarely finds anything for one-line prompts | Over 50 commits at least half of the flags are right and lead to a fix |
| A4 | **`ccx ask "question"`** (opt-in) | A small helper reads the code and answers with file and line, so the main session's context stays small | Usage only | 37 to 43 % cheaper per question in a 141K-token session, equally right, but about 20 s slower | Measured with Opus at high effort; dropped if it is still slower and usage is not short |

A1 and A3 need no choice by the agent, which is what makes them work at any effort level. A4 pays for A1 to A3 in usage,
if that is ever needed; the others cost next to nothing.

## What the trials say about building them

- **Do not count on an agent choosing a tool.** With `check` only described in the system prompt, agents ran the command
  that `CLAUDE.md` names. Either ccx acts by itself (A1, A3), or the project's rule names the tool (A2): ccx offers that
  line and never writes it unasked.
- **A note in a tool result states facts; it gives no orders.** Orders were distrusted or followed too literally. What
  the facts mean ("a flaky test is not failing work") goes into the system prompt that ccx adds.
- **One shell command for both agents.** Claude gets A1 and A3 through hooks. Codex has no event for a failed tool, and
  whether it passes on what `postToolUse` prints is untested, so ChatGPT gets A1 through `ccx check` until a spike says
  otherwise.

## How each fits what exists

- **A1** extends the [failed-build line](../design/sessions.md#conflict-guard) on `PostToolUseFailure`. It also needs
  `PostToolUse`, because a test run piped into `tail` exits 0. Start with `cargo nextest` and `cargo test`; at most 15
  failing tests and a time limit; inside the [build lock](../design/sessions.md#build-lock). Keep a count per test of
  "failed in a full run, passed alone", which is better evidence than one pass. If the crate depends on a changed one, the
  note says that a new race is possible.
- **A2** sits beside [`ccx commit-mine`](../design/sessions.md#commit-only-my-changes) and uses the guard's ledger to
  test only this session's files. `cargo metadata` gives the dependents; a changed workspace file means all crates. Some
  tests read other crates' files (`wiki` here), so a project can list crates that always run.
- **A2b** relaxes "never commit failing work", so it is off until the owner turns it on for a project.
- **A3** is a narrow form of the [fresh-eyes review](context-and-quality.md) (M10.3): only what was asked for or claimed
  and is not there, no bugs or style. M10 says a review is never automatic, so it is off until the owner turns it on. It
  uses the one-shot runner of the retros (`codex exec` for ChatGPT) and may continue a turn once, never twice.
- **A4** is the shell form of bulk reading in a sub-agent (M10.4) on a small model (V2.4).

Each gets an off switch and its own usage lines in the ledger.
[Ideas that were counted and dropped](../findings/agent-tools-2026-12-26.md#not-worth-a-tool) are in the finding.
