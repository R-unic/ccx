# Retro audit, 2026-12-25

How obtained (no Claude usage): read `improvements.json` (76 proposals), `retro_spend.json` and the `retro` lines of
`ledger.jsonl`; ran the real CLI 2.1.358 against the local stand-in API (`tools/fake_api.py`); printed what a retro of
real sessions would be given (`cargo run -p ccx-workflow --example retro_prompt -- <session.jsonl>`); scored the newest
45 sessions of each of two projects before and after the fixes (`--example signals`); and sorted the failed tool calls
of 14 days of transcripts by cause. Everything under "Found and fixed" was fixed the same day.

## Found and fixed

**Retros paid for MCP tools they cannot use.** `--tools ""` removes only the built-in tools. With no tool search to
defer them, every MCP tool's schema goes into the request. Stand-in API, one local server with 30 tools, request size
in characters:

| Flags | Total | Tools |
|---|---|---|
| `--tools ""` (as it was) | 59,085 | 47,944 |
| and `--strict-mcp-config` | 11,541 | 554 |

In the ledger 10 of the 14 retros since 12-14 wrote 49k to 58k tokens to the cache ($0.20 to $0.24 of the $0.25 cap)
and 4 wrote 13k to 20k ($0.05 to $0.10), for prompts of about 7k to 10k tokens. That the extra 40k or so are the
account's claude.ai connectors, present only when they connect in time, is inferred: the request itself was not seen.
Skill evaluations and commit message drafts had the same flags. The saving on a real retro was not
measured.

**"Typed in N sessions" was the CLI's own text.** The summary the CLI saves after a compaction is a user message, so its
fixed sentences filled all 10 slots of what the prompt calls the strongest evidence (one project's current retro). It,
and messages ccx sends for the person, no longer count. A file read again after a compaction is no longer waste.

**Unrelated failures were called one pattern.** Commands were grouped by their first three words, so everything
starting with `cd /c/...` was one failure "in 5 sessions". One accepted rule cited such a count of 10 sessions and was
proposed for removal three days later as never seen. Failures now group by their message, else by program and script, and huge reads by
file name, whatever worktree they were in.

**A fifth of the failures were searches that found nothing.** Of 1,736 failed calls (rough sort by a script, without auto
mode's no-verdict ones), 352 were exit code 1 from a script whose last command was a grep with no match. They had produced two accepted CLAUDE.md
lines and still filled later retros. They are not counted any more: 199 failed calls became 151 over the 90 sessions,
and two sessions that had a retro would not be suggested one.

**The evidence cut off the error.** Excerpts kept the first 300 characters, but a script fails at the end. They now keep
the text around the message, or the start and the end. Also, a session was matched on the whole output and a proposal on
its cut excerpt: 13 of 139 signatures could not be found even in the session they came from, which reads as "never
seen" when a rule is considered for removal. Both now use the kept text (and the old form, for older proposals).

**Smaller ones:** a failed run's cost was not counted toward the weekly cap; a proposal citing no evidence was accepted
although the prompt forbids it; a denial that ended the turn counted twice; corrections typed without an apostrophe
("why didnt you", "i meant") were missed; Reject, Revert and Edit saved over changes another ccx window had made; the
allow-rule check let `Bash(rtk proxy:*)`, `Bash(python:*)` and `Bash(cargo test && ...)` through (none was ever proposed).

**The prompt:** CLAUDE.md is shown up to 16,000 characters (was 8,000; all three projects' files are longer than that and
lost their middle), accepted lines that stand in it are not listed a second time, and quirks of general tools (rtk, the
shell, ccx) are asked for as notes: 7 of the 11 rejected CLAUDE.md lines were turned down as something ccx should do.

## Seen, not changed

- A retro through `codex exec` still loads the user's Codex config, so its MCP servers start. `--ignore-user-config`
  (used for commit drafts) would also drop the model set there, which a retro falls back on.
- "Not doing its job" removals are judged on broad signatures: a line about not using `cd` was measured on every
  "No such file or directory" of the project.
- Failing test runs are the largest group of failed calls that say nothing about a mistake (235 of 1,736). They are kept,
  because accepted lines about locked and load-sensitive tests came from them.
