# A full self-audit, 2026-12-30

No Claude usage. How obtained: `cargo run --release -p ccx-workflow --example self_audit` and `--example verdicts`, the
loop audit (`audit`) through a temporary example that was not kept (so no before/after friction figure), then `ccx.log`,
the inbox, the projects' CLAUDE.md files and `git` read by hand.

## The weekly check of ccx's own records

It printed 3 findings. None needs a change:

| Found | Cause |
|---|---|
| "submit waited # ms", 14 times in 7 days (4 before) | Short waits are no longer warnings. The two long ones (2.5 and 2.8 s) were ChatGPT session starts, fixed by `1e68b1c` later that day |
| `codex thread list` timed out 3 times (once before) | A listing is asked again since `4901d80`; none logged as failed since 2026-12-27 |
| Merges: 10 of 40 copies left out | All 10 are log lines that name no copy, from an older ccx, told apart by session number within one run. No copy named in the log was left out |

It takes 41 to 48 s in a release build (82 s in debug), reading 1,835 session files (4.86 GB, 30 days) for the savers.
The [2026-12-27 figure](self-audit-2026-12-27.md) of 0.7 to 2.0 s is from before the savers were tallied.

Savers, 30 days: the bulk-output refusal fired 34 times, was undone 6, cost 1.24M input tokens in extra steps and saved
1.41M. Read-dedup fired 5 times and was undone 3, costing 45k for nothing saved; 5 firings are too few for it to be
judged (10 are needed). The output filter fired 9 times, none undone; what it saves is not priced.

## The loop's audit of itself

- It gave 24 warnings. 23 were accepted changes rewritten or removed by hand since (CLAUDE.md tidied), each advising
  **Revert**, which refuses anything but the exact text. The view lists 8 findings, so they could hide the rest.
  Fixed: these are one note now. 1 warning is left (a removed line that is back).
- Accepted CLAUDE.md lines against the failure each targets (`verdicts`): 1 helped, 13 flat, 0 worse, 32 with no
  verdict, 4 with nothing to count.

## Seen by neither

7 branches of session copies in this repository, last committed 2026-12-18 to 2026-12-25, have commits that are not on
`master`; the weekly check looks at 7 days of log. Most of that work has since been done another way. Not on `master` in
any form: `81a1b72` (`worktree-magical-swinging-summit`: smart punctuation, image links, hidden HTML comments, table
column alignment) and the half of `ad60e16` (`worktree-synchronous-wobbling-seal`) that names a local model on its
replies. `81a1b72` was merged the same day.
