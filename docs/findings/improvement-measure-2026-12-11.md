# Why the self-improvement before/after figure is unreliable (2026-12-11)

How obtained: read `improvements.json` (40 proposals) and compared it with the 200-session numbers in
[retro-thresholds-2026-12-09.md](retro-thresholds-2026-12-09.md); read `signals.rs` (`friction`), `improve.rs`
(`friction_since`) and `inbox.rs` (`mean_friction`). No tokens used.

- **Baselines come from spikes.** Friction per session over 200 sessions averaged 0.06. The ten recorded baselines of
  accepted proposals averaged 0.31 (0.0 to 0.5), because a retro is only suggested for a session with friction, and the
  baseline is the mean of the newest 10 sessions including that one. A quiet stretch afterwards reads as "helped"
  (0.5 to 0.0 passes the 0.5 threshold) whether or not the change did anything: regression to the mean.
- **The figure ignores the main target.** `friction` is corrections, interrupts, denials and repeated failures. Tool
  errors and waste are outside it, yet 16 of the 22 accepted proposals in the earlier sample cited tool errors.
- **Overlapping changes share credit.** Each accepted change is judged against the same newest sessions.

The retro prompt also had three gaps, fixed on the same day: a CLAUDE.md over 8,000 characters was cut at its end, where
accepted lines are appended (one of the owner's CLAUDE.md files is 8,936); every earlier rejected or accepted proposal
was pasted whole into every retro prompt (a rejected skill edit can be 12,000 characters); and a rule CLAUDE.md already
had was only discouraged in the prompt, not checked.
