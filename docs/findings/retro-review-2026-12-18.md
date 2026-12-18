# What retros have produced (2026-12-18)

How obtained: read `%APPDATA%\ccx\improvements.json` (60 proposals, 3 folders; no tokens) and compared the "should be a
ccx feature" rejections and accepted notes with the guard and lock code.

- Outcomes: 38 CLAUDE.md lines accepted, 2 reverted, 10 rejected; 6 notes accepted; 3 retirements; 1 workflow rejected
  (a one-off port effort).
- Rejection reasons: 5 of the 10 rejected lines said the fix belongs in ccx, not in a rule (guard commit blocks, big
  outputs, `rtk grep` needing `-r`). 2 said "not enough evidence"; the rest were a duplicate, "use worktrees" and
  "check the file's modified time".
- Already built in ccx from retro evidence: a refusal that says to commit only your own paths and goes through on a
  retry (`guard.rs` `check_commit`); naming a session that is no longer running; a named file warns instead of
  refusing; the lock refusal that names the build and says nothing ran (`69bdd24`).
- Not built: stopping bundled `cat` of several files or a transcript dump from putting 20-27k characters into context
  (evidence in 5 and 3 sessions); `rtk grep` over a directory exiting 2 without `-r` (an rtk behaviour, outside ccx).
  Whether a ccx-side output cap would pay is unmeasured.
- `CLAUDE.md` after this review: two pairs of overlapping rules merged (blocked removals; worktree path and git
  rules); no rule dropped.
