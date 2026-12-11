# `ccx commit-mine` with a real `claude` (2026-12-11)

How obtained: `python -I tools/spike_commit_mine_real.py <account>` (Sonnet, one turn per session, through
`cswap run`, in scratch repos), with a debug `ccx.exe` of the day. A made-up other session had one edit of the file on
record, sent through `ccx hook guard` like a real `Edit` call; the real session ran ccx's guard and shell-edit hooks and
was told to commit only its own changes with `commit-mine`, as the guard's messages put it. Three runs, about 10 to
17 s and $0.05 to $0.06 per session.

| Case | First run | After the fixes |
|---|---|---|
| A. Edits `greet.py` and the line of `config.py` the other session changed, then commits both | `greet.py` committed, `config.py` left out with its reason | Same |
| B. Changes `notes.txt` with `sed -i` next to the other session's edit, then commits | Nothing committed: "only another session changed it" | Only its line committed (Claude ran `sed` and the commit as two calls) |
| C. As B, with `sed` and `commit-mine` asked for in one Bash call | (not run) | Only its line committed |

- **Claude reads the "left out" list.** In both A runs it said that only part was committed, named the left-out file
  and why, noticed that its commit message described the left-out change, and asked before taking the other session's
  edits with a path commit. It did not take exit 0 as all done.
- **A shell edit and the commit in one call were missed.** In the first B run Claude chained them unasked
  (`sed -i ... && ccx commit-mine ...`). The shell-edit hook records a call's edits when the call ends, after the
  commit, so the file was the other session's alone. Fixed the same day: `commit-mine` records this session's
  still-running shell calls first (case C).
- **A note was misread.** The shell-edit note ended "anything in it on no session's record went in too"; Claude
  reported that its own `sed` edit "wasn't on any session's record". Reworded to "changes that no session made (a
  formatter or generator run by hand) would have gone in with yours"; the C run then reported it correctly.
- **Not covered:** whether Claude reaches for `commit-mine` when only the guard's own lines name it (here the prompt
  did), and Opus (only Sonnet ran).

Also found while building it, in daily use: the edit warning named a session whose 13-hour-old edits of a file were no
longer in it, once this session's own first edit had made the file dirty again, and the commit guard printed each line
once per matching `if` rule (46 of 118 lines since 2026-12-08). Both are fixed
([design](../design/sessions.md#conflict-guard)).
