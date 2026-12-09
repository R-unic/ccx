# Retro and audit thresholds against real data (2026-12-09)

How obtained: `cargo run -p ccx-workflow --example signals -- <history folder> 200` on the 200 newest ccx sessions of one
user's history (no tokens), and the user's `improvements.json` (27 proposals: 22 accepted, 4 rejected, 1 reverted).

## Sessions (n = 200)

- Median 25 tool calls per session, p90 86.
- Friction (corrections + interrupts + denials + repeated failures): 194 sessions 0, 1 session 1, 5 sessions 2. Mean 0.06.
  Corrections 1, interrupts 5, denials 5, repeated failures 0 in total.
- Tool errors: 118 sessions 0, 43 with 1, 21 with 2, 9 with 3, 9 with 4 or more (7 with 5+).
- Huge outputs: 51 sessions with 1 or more, 7 with 3+. Repeated reads: 1 session with 1. Filtered output fetched again: 9
  sessions with 1, none with 2+. Clashes with other sessions: 85 sessions with 1 or more, 18 with 3+, 7 with 4+.
- `worth_a_retro` was true for 30 of 200 sessions (15%).

## Proposals by the evidence kind they cite

| kind | accepted | rejected | reverted |
|---|---|---|---|
| tool_error | 16 | 2 | 0 |
| other_session | 3 | 2 | 1 |
| big_output | 2 | 1 | 0 |
| correction | 1 | 1 | 0 |
| interrupt, denial, repeated_failure | 1 each | 0 | 0 |

(A proposal can cite several kinds.) Clashes with other sessions had the lowest acceptance (3 of 6) and the only revert,
and they fire on 9% of sessions at the old threshold of 3, because this checkout is shared on purpose.

## Decision

- Clashes with other sessions: threshold 3 to 4 (18 sessions to 7). Small sample (6 proposals).
- Unchanged: 5 tool errors (the best source of accepted proposals; 3 would add 11 sessions with no evidence of value),
  2 corrections/interrupts, 3 denials, 2 repeated failures, 3 repeated reads and 2 refetches (never reached in 200
  sessions, so nothing to tune against), and the audit's 0.5 friction-per-session difference (the mean is 0.06 per
  session and accepted baselines were 0.0 to 0.5; with 3 sessions after a change, 0.5 means at least 2 new events).

Revisit when there are 30+ decided proposals or a second user's history.
