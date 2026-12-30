# How often a verdict was chance (2026-12-30)

No Claude usage.

## Trial groups

How obtained: exact binomial sums over two groups of `n` sessions that hit a failure at the same rate (0.2, 0.4, 0.6 or
0.8), so the line does nothing.

| Rule, sessions a group | Called "helps" | Called "fails more" |
|---|---|---|
| Rates only, 5 | 4 to 14 % | 4 to 33 % |
| Rates only, 10 | 1 to 16 % | 11 to 22 % |
| Rates only, 20 | 0 to 18 % | 7 to 12 % |
| With the gate, 5 | 2 to 3 % | 2 to 3 % |
| With the gate, 10 | 1 to 5 % | 2 to 5 % |
| With the gate, 20 | 0 to 5 % | 5 % |

The gate is Fisher's exact test, one side, at 0.1. It costs speed: a line that takes a failure from 60 % of sessions to
10 % is called helpful in 43 % of trials at 5 a group (65 % without the gate), 80 % at 10 and 98 % at 20.

So 5 sessions a group is enough to believe a verdict only with the gate, and then only for a large effect.

## Accepted changes

How obtained: `cargo run --release -p ccx-workflow --example verdicts` over one user's inbox and saved sessions, before
and after the gate.

| CLAUDE.md lines and notes | Before | After |
|---|---|---|
| Helped | 23 | 2 |
| Flat | 14 | 14 |
| Worse | 0 | 0 |
| No verdict | 18 | 39 |
| No signature | 5 | 5 |

Most of the 21 that lost "helped" had 1 to 3 hits in 30 sessions before and none after. The
[2026-12-29 figures](self-improvement-2026-12-29.md) counted them as helped.
