# What the weekly check could not see, 2027-01-02

No Claude usage. How obtained: one user's `ccx.log.1` and `ccx.log` (2026-12-18 to 2027-01-02) counted by short
scripts, read against what [`self_audit`](../design/automation.md#w6-self-improvement-loop) looks for.

| In the log | Why the check missed it |
|---|---|
| A restart loop on 2026-12-18: one session restarted 811 times in 30 s, each time starting and stopping a `claude` | The lines are `INFO`; only `WARN` and `ERROR` were read. It has not recurred |
| 32 freezes of the window, 1.2 s at the median; 14 of them outside the app's own steps. The longest, 54 s, may be the machine sleeping | A fault that stays as frequent as it was is not "new or 3 times as frequent". Freezes were also watched for only 20 s after a session was closed |
| Any panic | All panics had the same shape (`PANIC on thread #`), so dismissing one task would have hidden every later one |

Built since: `logs\health.jsonl` records slow UI-thread steps (250 ms), processes ended before any message, message
kinds of either agent that ccx does not read, errors shown and start-up time, and the check files a task for what is
over budget. A warning logged 10 or more times in a week is filed even when it is not growing.

Checked: one run of a debug build against the mock `claude` in a separate profile wrote a start (1,759 ms), a process
that got no message, and a 457 ms step (`pump: prewarm`, the process start on the UI thread). That shows the records
are written; none of the three is a figure for a release build on real work. On the real records above the check still
files only the copies left unmerged, since there are no measurements yet.
