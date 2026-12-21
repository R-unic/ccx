# Codex rate-limit reads, live (2026-12-20)

How obtained: `cargo test -p ccx-session --test real_codex real_codex_rate_limits -- --ignored --nocapture`, real `codex`
on the ChatGPT login (free plan), model `gpt-6-luna`, one turn ("Reply with just: ok"), 6.8 s in all.

- `account/rateLimits/read` sent once the thread is ready, with no turn yet, answered: one window, `43200m` (30 days),
  utilization 0.11. So the meter has a value before the first message.
- The read sent when the turn ended also answered and filled the meter again: same window, utilization 0.11. One tiny
  turn did not move the figure at the shown precision, so this proves the second read works, not that it changes
  the number; a longer turn would be needed to see the value move.
