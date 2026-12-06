# Output quality (Q-series): parked

Goal: remove wasted turns and wrong answers. It was measured first, over 1,679 sessions and 98,201 tool calls: **every
event is 2 per 1,000 calls or less**, and the largest avoidable cost is about 0.1 % of tokens
([../findings/measurements.md](../findings/measurements.md)). So most of this is not worth building now.

**Built:** `ccx quality-report` with the event scanner and hook audit (Q0.1, Q0.2), and the exact cargo summary line
(Q2.1).

## Ruled out

| Item | Why |
|---|---|
| Q1.1 to Q1.3 edit guard (stale read, near-miss help, CRLF) | The CLI fires no hook when `Edit` validation fails |
| Q4.1 repeat-failure interrupt | Same, and 0.11 per 1,000 calls |
| Q3 pinned constraints across compaction | 0 post-compaction corrections in 33 compactions |
| Q5.2 prompt hints for edit misses | Costs more tokens than the misses |

## Reconsider only with new evidence

| Item | What it would take |
|---|---|
| Q1.4 post-edit syntax check (`PostToolUse` does fire) | Count fix-up edits after a bad edit first |
| Q2.2 say which lines a truncated result omitted | Re-runs after filtered output showing up |
| Q2.3 rank Grep results | A way for a hook to replace tool output |
| Q2.4 diff-aware re-read | More wasted reads than 1.3 per 1,000 |
| Q3.4 warn that files read earlier changed | Stale-edit errors rising (the CLI already blocks them) |
| Q4.2 "no test run this turn" chip | False-positive rate under 10 % on a labelled sample |
| Q4.3 quality rates in the retro view | Something worth comparing |
| Q5.1 attach a file outline to prompts | Fewer tokens per task in a replay |
| Q5.3 "edited files not in the plan" caption | Cheap, UI only; build if scope creep is a complaint |
| Q0.3 hook counters, Token history section | Any new hook |

## Rules for a new hook

Failure bias, stateless (rebuild from `transcript_path`), never widens permissions, per-feature off switch, a retry
always gets through, and an offline replay on recorded sessions before it is kept. Do not claim a gain from under 200
events or 30 sessions. Only `user`, `assistant` and `system` transcript lines are conversation; counting others
double-counts.
