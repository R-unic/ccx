# The weekly self-audit on past records, 2026-12-27

How obtained (no Claude usage): `cargo run -p ccx-workflow --example self_audit -- <time>` on one user's `ccx.log`,
`ccx.log.1` (from 2026-12-05) and `guard\log.jsonl` (146,621 rows), as if it had run at each time. It compares the 7 days
before that time with the 7 before those.

| As of (UTC) | Found | Worth a look |
|---|---|---|
| 2026-12-19 00:00 | 4 of 37 separate copies not merged | yes |
| 2026-12-23 00:00 | 8 turns with `terminal_reason=completed` logged as failed (2 the week before); 6 of 42 copies not merged; "submit waited # ms" new, 4 times | the first two |
| 2026-12-26 12:00 | 6 of 23 copies not merged; `codex thread list` timed out 3 times, never before; "submit waited" 14 times | the first two |
| 2026-12-28 03:59 (**Check now** in a window, on a copy of the records) | 7 of 21 copies not merged; `codex thread list` 4 times; "submit waited" 13 times against 1 | the first two |

- **It finds both faults of the [2026-12-26 audit](retro-audit-2026-12-26.md)**, good turns taken as failed and merges
  given up, three days before that audit was done by hand.
- **It depends on the day it runs.** On 2026-12-26 the failed turns are no longer reported, since the week before already
  had many. A task filed earlier stays open, so a weekly run would have kept it.
- **One finding is noise:** "submit waited 50 ms for the session to start" is a timing line written as a warning. Once
  dismissed it is not filed again.
- **Merges are still the largest open problem:** for 7 of the 21 copies tried in the week to 2026-12-28, ccx's last
  attempt failed. 3 more had failed in the 6 hours before, which the check leaves out since ccx tries again. All 10
  failed because the main checkout had uncommitted changes to the same files. Whether someone merged them by hand
  afterwards is not in the log.
- **Not found:** the bulk-output guard's poor return. Its refusals are about as common as the week before, and the
  audit does not know what a refusal saved. That needs S14 in the [roadmap](../roadmap/self-improvement.md).
- **Time:** 0.7 to 2.0 s in a debug build, off the UI thread, once a week.

No week of these records was without a finding, so that a quiet week files nothing is shown by tests only. The thresholds
(3 times as often, 3 warnings, 3 copies, 10 refusals) were not tuned beyond this.
