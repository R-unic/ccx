# Measuring the failure a change targets (2026-12-12)

How obtained: a temporary program ran `ccx_workflow::targets` over one user's inbox and history (two projects, 816 and
443 sessions; no tokens).

- Friction per session rarely moves ([thresholds](retro-thresholds-2026-12-09.md)); by signature, accepted changes show
  differences such as 7 of 30 sessions before and 0 of 30 after (read-before-Edit), 9 to 2 (blocked removal of a build
  folder) and 5 to 4 (check a server started).
- The first version took any command output as the error message and offered to remove nearly every rule: signatures
  that never matched again looked like rules never needed. Output with no recognisable message now counts by program,
  and a rule whose failure stopped is kept.
- Reading the sessions around each accept time (228 of 443) took about 4 s in a release build, 142 of 816 about 1.8 s;
  the app keeps each file's result until the file changes.
- Not shown: that any change caused the difference. Sessions differ, and recurring evidence favours a high "before".
