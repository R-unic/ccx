# Usage audit, 2026-12-11 to 12-13: interference unchanged, tools dominate live turns

Method as in the [2026-12-07 audit](usage-audit-2026-12-07.md#method), over `sdk-cli` (ccx) transcripts from
2026-12-11 (UTC) on: `python -I tools/usage_audit/overview.py 2026-12-11`, `interference.py`, `guard_report.py`,
`cache_misses.py`, `cache_buckets.py`, and `ccx speed-report`. Weighted tokens are a proxy for usage. No Claude usage.

## Usage

| | 12-08 to 12-10 ([audit](usage-audit-2026-12-10.md)) | 12-11 to 12-13 |
|---|---|---|
| Sessions / prompts (all projects) | 136 / 318 | 161 / 431 |
| Weighted tokens per prompt | 260K | 210K |
| API calls per prompt | 13.8 | 10.0 |
| Context per call, median | 89.0K | 91.6K |
| First-call context, median | 31.4K | 34.6K |
| Cache hit rate | 97.8 % | 96.9 % |

The task mix differs, so no gain or loss is claimed from per-prompt figures. The first-call rise is mostly project mix:
by project and CLI version, the ccx repository stayed at 31K to 33K, and a Java project read 34K to 36K. Cache-miss
rewrites were 0 in the ccx repository and 1.5 % of weight in the Java project.

## Other sessions' work

`interference.py`, share of all weighted tokens:

| Window | Flagged responses | Whole runs (upper bound) |
|---|---|---|
| Since 12-06 ([baseline](measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08), read 12-08) | 10.4 % | 24.8 % |
| 12-08 to 12-10 | 9.7 % | 40.2 % |
| 12-11 to 12-13 | **12.2 %** | 32.4 % |

- **No reduction with the guard, build lock and `commit-mine` in place.** 191 episodes in 97 of 161 transcripts.
- **Commit and staging is half of it** (256 of 498 flagged responses). The sample sentences are mostly Claude working out
  whose a change is before it stages or commits, or setting aside another session's failing test.
- **A Java project holds 73 %** of the flagged weight (8.1M of 11.0M), the ccx repository most of the rest.
- **Worktree sessions are flagged less:** 3.1 % against 11.0 % in the shared checkout (both projects, since 12-06).
  Weak: only 7 of 537 transcripts ran in a worktree, and they may have had different tasks.
- `commit-mine` ran in 18 shell calls, against 195 with `git commit`. Not every commit touches a shared file, so this
  does not show it was missed.
- Guard log: 108 messages to Claude, about 29K tokens before re-reads; 8 minutes of lock waits.

The scan is a regex: a sentence that only notes another session's file counts the same as real untangling.

## Where live turns go

`ccx speed-report`, 549 recorded turns (all of them, not only this window):

| Bucket | Share |
|---|---|
| Tools running | 72.5 % |
| Thinking | 11.8 % |
| Rest of the model's time | 10.9 % |
| Waiting on questions and plans (20 asks, median 1.6 min) | 4.0 % |
| Until the first token (median 1.1 s) | 0.6 % |
| Waiting on approvals (18 asks) | **0.1 %** |

- Approval waits are too small to matter, so allow-rule suggestions (V1.2) and batch review (V1.3) would save almost
  nothing for this user.
- Tool time from transcripts in this window (20.3 h, parallel calls counted each): the Java project's test runner 4.4 h
  (mostly its unit tests), `cargo test`/`nextest` 5.1 h. Both are the projects' own builds and tests.

## Not measured

- Whether a worktree per session cuts the flagged share: needs paired use, or two weeks with it on.
- How much of the tool time is lock wait outside ccx's build lock.
