# Retro and session audit, 2026-12-21 to 12-24

How obtained (no Claude usage): read `%APPDATA%\ccx\improvements.json` (12 proposals since 12-18), ran
`tools/usage_audit/overview.py`, `interference.py` and `guard_report.py` with 2026-12-21, scanned the failed tool calls and
results over 18,000 characters of the ccx (`sdk-cli`) transcripts since then, replayed the refused commands through the
new guard, and fed the Bash commands since 12-22 to `rtk hook claude` 0.42.4.

## Retro outcomes

12 proposals since 12-18: 8 CLAUDE.md lines, 2 notes and 2 retirements, all accepted. Of the notes, one is the CLI's own
worktree isolation (not ccx's guard) and one is about a project's script. Several lines repeat one stumble: `ls` exiting
2 because one path of several is missing, which the efficiency prompt did not mention.

## Usage

58 ccx sessions, 153 prompts, 74.9M weighted tokens; cache hit 97.6 %; median context per call 113.6K; 19.7 API calls
per prompt. The task mix differs from the [12-13 audit](usage-audit-2026-12-13.md), so no gain or loss is claimed.

Other sessions' work: flagged responses fell to **2.6 %** of weight (from 12.2 % in 12-11 to 12-13); whole runs 34 %
(32.4 %). Cause not isolated (worktrees, separate copies and the guard all changed).

Hooks: 24,339 runs; the ledger hooks are asynchronous and the guard told Claude something 13 times.

## Bulk-output guard: most refusals were wrong

12 refusals in the guard log, about 10 distinct commands (resumed transcripts repeat them). 6 were wrong, each costing
a turn:

- a heredoc body writing a script to a file, or a script's own string, read as commands (3);
- `cat file | sed -n` ranges (2);
- a script that reads a glob of transcripts and prints only a set of keys (1).

Another was met while doing this audit (writing a script that mentions `*.jsonl`). Fixed the same day; on replay the
whole-file `cat` dumps are still refused and the wrong ones run.

## Auto mode and rewriting hooks

CLI 2.1.357 refuses a call whose input a hook changed after auto mode reviewed it ("gave no verdict"), and the other
calls sent with it. Since 12-22: of 1,373 Bash calls rtk would rewrite 347 (bare `grep`, `cat`, `ls`, `git`); 4 of those
were refused this way and 3 calls sent with them. The `# rtk` prompt now says so. Whether that lowers the rewritten
share is not measured.

## rtk hid a failed test

In this audit's own test run `rtk cargo nextest run --workspace` (rtk 0.42.4) printed `cargo nextest: 1188 passed` and
nothing else, while the run had 1 failure (`Summary ... 1188 passed (1 slow, 78 leaky), 1 failed`, in rtk's tee log).
The failing line read `FAIL + LEAK`. ccx's own filter does not handle nextest. A `CLAUDE.md` line now says to use
`rtk proxy`. The failed test (typed keys answered while PowerShell was still echoing them under load) now runs alone.

## Seen, not changed

- UI thread stalls: 10 since 12-19 of 1.2 to 12.3 s with last step `pump`, and one of 54 s closing a session on 12-19.
  The log does not say what in `pump` took the time.
