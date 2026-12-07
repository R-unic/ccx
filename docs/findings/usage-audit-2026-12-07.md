# Usage audit: ccx against plain Claude Code (2026-12-07)

Where usage goes in ccx sessions, compared with the Claude Code sessions just before ccx became the daily driver.

## Method

- Source: every main transcript in `~/.claude/projects` plus its `subagents/` files, read by the scripts in
  `tools/usage_audit/` (`python -I tools/usage_audit/overview.py 2026-11-22`; `PROJ=<project dir>` limits it to one
  project; the others take project dir names as arguments).
- **ccx** = sessions whose `entrypoint` is `sdk-cli` and that started on 2026-12-06 or 07 (all of them were run by ccx).
  **Claude Code** = `claude-desktop` or `cli` sessions started 2026-11-22 to 2026-12-05. Sessions in `%TEMP%` folders
  (tests, trials) are left out. Usage is counted once per assistant message id (a message spans several lines); no
  message id appears in two files.
- **Weighted tokens** stand in for usage: input 1, cache write 2 (all writes were 1-hour), cache read 0.1, output 5,
  relative to the input price. Plan usage is not published per token, so this is a proxy; it puts the model mix aside
  (Claude Code was 88 % Sonnet and 12 % Opus by weight; ccx was all Sonnet, so the proxy flatters Claude Code if anything).
- A **prompt** is a user message typed by a person (not a tool result, meta line, compact summary or slash command).

## Result: ccx uses about 45 % less per prompt

| | Claude Code | ccx |
|---|---|---|
| Sessions / prompts (all projects) | 489 / 2,303 | 214 / 367 |
| Weighted tokens per prompt | 340K | 197K |
| API calls per prompt | 10.9 | 11.4 |
| Context per call, median | 166.5K | 65.7K |
| First-call context (system prompt, tools, memory), median | 59.3K | 30.2K |
| Cache hit rate | 98.1 % | 95.8 % |

Same project, to take out the task mix:

| | Claude Code | ccx |
|---|---|---|
| ccx repository: sessions / prompts | 45 / 97 | 191 / 297 |
| ccx repository: weighted per prompt | 360K | 199K (−45 %) |
| ccx repository: API calls per prompt | 14.2 | 11.6 |
| ccx repository: edits per prompt | 0.75 | 1.83 |
| A Java project: sessions / prompts | 434 / 2,083 | 23 / 70 |
| A Java project: weighted per prompt | 334K | 186K (−44 %) |
| A Java project: prompts per session, median | 3 | 3 |
| A Java project: context per call, median | 166.9K | 79.4K |

Where the weight goes, per prompt, ccx repository (`cache_buckets.py`):

| Bucket | Claude Code | ccx |
|---|---|---|
| Cache read | 198K | 84K |
| Cache write as context grows | 62K | 57K |
| Output | 70K | 38K |
| First call of a session | 16K | 14K |
| Cache misses (whole context written again) | 14K | 6K |

The saving comes from smaller contexts (half the first-call size, and calls that carry less history), fewer calls per
prompt, and about half the output. The sample is two days against two weeks, and the tasks differ; the Java project
had the same prompts per session in both, so session length alone does not explain it.

## Tool output

- Tool results per prompt in the ccx repository: Bash 25.6K → 15.4K characters, Read 11.0K → 20.3K, Grep 1.8K → 7.7K;
  about 7 % more in total, alongside 2.4× the edits per prompt. In the Java project Read and Grep went down
  (11.9K → 6.0K, 3.4K → 2.1K).
- Exact re-reads of an unchanged file: 8 of 991 reads in ccx, all images or task output files (`reads.py`). No single
  file dominates reads (the largest is 4 % of read characters).
- Calls that only update a task list or plan (a whole round trip each): 2.6 % → 0.4 % of calls in the ccx repository,
  3.6 % → 0.1 % in the Java project (`bookkeeping.py`).

## Where ccx did worse, and the fixes

1. **Account switches mid-turn.** 8 cache misses, all caused by `cswap switch` (ccx log) while the session was
   mid-turn: about 567K tokens written again (1.1M weighted, 1.6 % of all ccx usage), and each turn lost Claude's
   earlier thinking (`cache_misses.py`; the transcript signs are in [cli-protocol.md](cli-protocol.md)). ccx's confirm
   box said sessions move "on their next message", but the CLI moves at its next request. Fixed in `a9d66a0`: the box
   states the cost with the live context, and offers "Switch after turns".
2. **A handoff note on a cold cache.** The note turn after 5.5 hours idle wrote 145K tokens for a 476-token note (294K
   weighted); the five notes written on a warm cache cost 11K to 38K weighted (`handoff_notes.py`). Fixed in
   `dea9540`: past the cache lifetime the offer leads with a plain handoff.
3. **The cold-cache tip suggested `/compact`**, which re-reads the whole context too once the cache has expired.
   Fixed in `ecc9c62`.

The ccx log has 12 `cswap switch` runs on those two days, two pairs of them 5 and 17 seconds apart; each of the 8
misses comes 2 seconds to 3 minutes after one. The other cache misses in ccx were 8 auto-compactions (expected), one resume
after 5.4 hours idle (what the `cache_cold` tip is for), and one miss 2 minutes after a switch with no account line in
the transcript (cause not found).

## Not measured

- Whether the fixes change usage: needs another audit after a few days of use.
- Plan usage (5-hour and weekly percentages) per prompt: the Claude Code sessions have no record of it to compare.
