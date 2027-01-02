# Built but unverified

## Needs the owner (device, account or spend)

| What | How to check |
|---|---|
| The event `cswap auto --json` emits on a real switch | Record it the next time one happens. `mock-cswap`'s `switched` is a guess |
| Fast mode speedup (V2.3) | Enable extra usage, then `python tools/spike_claude.py fast 3` with `SPIKE_MODEL=claude-opus-5-5` |
| Handoff outcome against `/compact` (X9.4) | Paired runs of the same task; spends tokens |
| Whether a keep-alive refreshes the cache without adding a turn (X9.3) | Small haiku trial |
| Disconnecting a claude.ai connector (Gmail, Docs...) from Settings > Plugins, and how many tokens it saves | Disconnect one in a logged-in session, compare the context panel before and after, start a new session and check it stays off |
| Remote Control turned on mid-turn: the owner reports it works (2026-12-09, no details). Still unchecked: whether the link the phone opened during the turn survives the restart or changes | Phone; one short turn |
| A session on a second account through `cswap run`, including `--resume` | Step 0 of [accounts.md](accounts.md); spends a few tokens |
| "Use free reset" button, shown only while a reset is held | Needs an account that holds one: send `get_usage` (see [the finding](../findings/free-reset-signal-2026-12-23.md)), record `rate_limits.cedar_ember` (null without a reset), then build the button on that shape. Using it spends the reset, so ask the owner first |

## Needs a recording or a real run

- `AskUserQuestion` and a real usage-limit failure: neither has a fixture from a real run.
- **Wrap-up past a limit:** built from the CLI bundle and the `wrapup` mock. At the next real limit, record the
  `rate_limit_event` lines, check the row and banner appear, that the wrap-up turn ends as a success, and that
  "Continue at reset" picks the work up.
- **Limit checkbox layout:** the limit card's checkbox, and the banner wrapping onto two lines in a narrow column, have
  no screenshot check yet (`limit` and `wrapup` scenarios).
- **WSL sessions:** run on a real distro and record a fixture (WSL is not installed on the dev machine).
- **Rebuild hand-over with a real `claude`:** checked with `mock-claude` only. Rebuild while a background task runs,
  then send a message: same process, task still listed, reply streams. Also with Remote Control on.
- **Stopping a background task with a real `claude`:** the `stop_task` request comes from the CLI 2.1.345 binary and
  is checked with `mock-claude` only (`bg_task` scenario). Start a background shell and an agent, press **stop** on
  each: the process ends, the row leaves the card, and record the lines as a fixture. Spends a turn or two.
- **Self-update:** "Check now" on an installed copy older than the latest release.
- **Install for me, then sign in:** the installers were run on a sandbox profile
  ([finding](../findings/installers-2026-12-31.md)), not followed by a sign-in. On a fresh PC or Windows user: press it,
  sign in from the card, and check that the Accounts page lists that login through `cswap` (with no stored account its
  only button reads "Log in another account").
- **Build lock with a real model:** that it follows the advice of a refused long-blocked build. A refused commit's reason,
  the edit warning and the line about a moved build are checked to reach the model
  ([finding](../findings/cli-protocol.md#how-the-cli-starts-hooks-cli-21358-2027-01-02)). Needs two sessions in one
  checkout; spends a few turns.
- **The build lock after a build that auto mode refused:** that the CLI runs the release on `PermissionDenied` (after a
  finished and a failed build it does). Look for `released` rows in `guard\log.jsonl`.
- **Handing back a blocked build, gain:** compare `advised` runs in `guard\log.jsonl` with the lock waits they replace.
  A full build in `ccx-side` can take longer than the wait, and where there is no way round the refusal is a wasted
  turn if the session had nothing else to do.
- **`dotnet test --artifacts-path`:** only `dotnet build` was tried beside normal `bin`/`obj`.
- Live turn breakdown (V0.3): seen on a mock turn and in unit tests. Check the figures after real turns with approvals,
  questions and sub-agents.
- Permission matcher (X5) against real CLI behaviour, and that a rule ccx writes is honoured.
- Extensions inventory (X6) against what `claude` itself reports.
- Whether the CLI clears old tool results (read-dedup assumes a 240,000-character horizon).
- Read-dedup hook audit: too few fires for a verdict (200 needed).
