# Built but unverified

## Needs the owner (device, account or spend)

| What | How to check |
|---|---|
| New session from Remote Control (M7): does the hook fire for RC prompts, and is the block reason shown there? | Turn the setting on, send `ccx new hello` from a phone. If the reason is not shown, push the URL as a notice instead |
| The event `cswap auto --json` emits on a real switch | Record it the next time one happens. `mock-cswap`'s `switched` is a guess |
| Fast mode speedup (V2.3) | Enable extra usage, then `python tools/spike_claude.py fast 3` with `SPIKE_MODEL=claude-opus-5-5` |
| Handoff outcome against `/compact` (X9.4) | Paired runs of the same task; spends tokens |
| Whether a keep-alive refreshes the cache without adding a turn (X9.3) | Small haiku trial |
| A session on a second account through `cswap run`, including `--resume` | Step 0 of [accounts.md](accounts.md); spends a few tokens |

## Needs a recording or a real run

- `AskUserQuestion` and a real usage-limit failure: neither has a fixture from a real run.
- **WSL sessions:** run on a real distro and record a fixture (WSL is not installed on the dev machine).
- **Self-update:** "Check now" on an installed copy older than the latest release.
- Permission matcher (X5) against real CLI behaviour, and that a rule ccx writes is honoured.
- Extensions inventory (X6) against what `claude` itself reports.
- Whether the CLI clears old tool results (read-dedup assumes a 240,000-character horizon).
- Read-dedup hook audit: too few fires for a verdict (200 needed).

## Needs eyes (screenshot review)

Light theme, narrow window with a collapsed sidebar, saved-session sidebar, Improvements view, and a Task Manager
screenshot showing the process grouping.
