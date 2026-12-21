# Retro suggestions on long Opus sessions (2026-12-21)

How obtained: a script (no tokens) over the newest 14 ccx sessions in `~/.claude/projects`, counting tool results over
20,000 characters (the huge-output signal) per model, de-duplicated by tool-use id.

- Twelve of the 14 sessions ran Sonnet 5.5: 0 to 2 huge outputs each, 5 to 147 tool calls.
- One session ran Opus 5.5 at extra high effort: 839 tool results, 16 huge ones (1.9%), which tripped the fixed
  "3 or more" trigger. 11 were `Read` calls of 440 to 760 lines of files that CLAUDE.md lists as too big to read whole
  (`session.rs`, `codex.rs`, `rewind.rs`, `limit.rs`), 4 were `sed -n`/`cat` ranges of the same files, 1 was a grep.
  Most had an explicit `limit`: a deliberate wide read to take in a module, not an unfiltered log.
- The earlier thresholds came from sessions with a median of 25 tool calls (p90 86), so a fixed count measured length
  there as much as waste.

Decision: failed calls, huge outputs, repeated reads, clashes with other sessions and refetched filtered output suggest a
retro only at a rate of at least 1 per 20 tool calls as well as the old count (`LONG_SESSION_CALLS_PER_EVENT`). A session
of 60 calls or fewer is unchanged (3 huge outputs pass the rate up to 60 calls; 5 failed calls up to 100). That Opus
session would not have been flagged; 3 huge outputs in 60 calls still are.

Not changed, not measured: the 20,000-character size, and whether the wide reads cost more than they save. A guard
against wide `Read`s of those files was not built: the reads were chosen on purpose and one refusal costs a turn.
