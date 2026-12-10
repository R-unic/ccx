# Usage audit, 2026-12-08 to 12-10: where usage cuts are still lacking

Same method as [the 2026-12-07 audit](usage-audit-2026-12-07.md#method): `sdk-cli` (ccx) sessions that started on or after
2026-12-08, `python -I tools/usage_audit/overview.py 2026-12-08` and its siblings. Retro proposals (`improvements.json`)
were checked too: all accepted ones are CLAUDE.md rules; none targets a usage lever listed below.

## Result

| | 12-06 to 12-07 | 12-08 to 12-10 |
|---|---|---|
| Sessions / prompts (all projects) | 214 / 367 | 136 / 318 |
| Weighted tokens per prompt | 197K | 260K (ccx repository alone: 321K) |
| API calls per prompt | 11.4 | 13.8 |
| Edit calls per prompt | 1.83 (ccx repository) | 3.38 (all projects) |
| Context per call, median | 65.7K | 89.0K |
| First-call context, median | 30.2K | 31.4K |
| Cache hit rate | 95.8 % | 97.8 % |

- **The per-prompt rise is mostly the task mix, not a regression.** 47 of the 85 ccx-repository sessions have one prompt,
  and the biggest prompts are "implement multi-session step N". Edits per prompt almost doubled, calls per prompt rose
  by a fifth, and the fixed part (first-call context 31.4K) did not move. Per prompt is a poor measure for
  long autonomous tasks; per edit or per finished task would need the M10.0 benchmark.
- **Cache misses are gone as a cost:** one miss in the ccx repository (after more than an hour idle, 0.25M weighted, 0.5 %).
  No account-switch miss: the 12-07 fixes hold.
- **Bookkeeping calls** (task list, plan updates that are a whole round trip): 0 in the ccx repository.
- **Weight by context size:** calls with 200K+ context are 14 % of calls and 22 % of weight; 100K to 200K are 31 % and
  37 %; under 100K are 55 % and 41 %. The ten heaviest sessions peak at 230K to 320K.
- **Where the weight sits** (ccx repository): cache read 55 %, incremental cache write 21 %, output 19 %, first call 4 %.

## Where cuts are still lacking

1. **Other sessions' work in the checkout: 10.4 % of weighted tokens in flagged responses (24.8 % over whole runs),
   unchanged from the 12-08 baseline.** 123 episodes in 78 of 136 transcripts, median 93 s, 12.5 h in all. The
   conflict guard has been on during this window and fired 229 times (about 28K tokens of context added), so it
   did not cut the share yet; whether it cut episodes needs the pre-guard baseline in
   [measurements.md](measurements.md) compared by cause, which this audit does not do. The sample sentences are Claude
   reasoning about a shared tree ("the other session's dirty files", "mid-edit", "stray staging"), so what removes the
   cost is one worktree per session (multi-session step 9, being built), not more warnings.
   Lock waits are 130 of the 213 minutes spent in hooks; they cost time, not tokens.
2. **Big whole-file reads are not the lever:** capped at about 2 % ([replay](big-reads-2026-12-10.md)). M10.5 dropped.
3. **Output is 19 % of weight and rose per prompt** (62K against 38K weighted per prompt), with the task mix as the
   likely cause. Terse replies (`3def18f`) are on; nothing new to cut without a quality measure.
4. **Starting context is flat at 31K** and costs about 16 % of weight (31K x 4,397 calls x 0.1 of 82.8M), the largest
   fixed item. What is left there is per-session MCP and tool switches (M10.2), which need a project that does not use
   them; none was found in this window.
5. **Shell output:** Bash is 4.3M characters over these sessions (2.9K calls, mean 1.4K); `sed` and `cat` calls average
   2.4K to 2.7K characters each (425 calls, 1.1M characters), reading files through the shell instead of Read. They
   bypass the Read hints; an `sed -n` range is already a range, so no change.

## Not measured

- Whether the guard cut episodes (needs a by-cause comparison with the baseline).
- Plan usage in percent per prompt.
- Per-prompt weight is not comparable across the two windows (task mix), so no gain or loss is claimed for either.
