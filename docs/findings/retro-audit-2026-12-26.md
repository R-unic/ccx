# Retro and session audit, 2026-12-26

How obtained (no Claude usage): read `improvements.json`, `retro_spend.json`, `ledger.jsonl` and `ccx.log`; scanned
5,122 tool calls and the typed messages of the transcripts since 2026-12-24; ran `guard_report.py` and
`interference.py` from that date; fed the 2,632 Bash calls to `rtk hook claude` 0.42.4. Follows the
[2026-12-25 audit](retro-audit-2026-12-25.md).

## Found and fixed

**Turns that worked were treated as failed.** 22 of about 260 turns since 2026-12-23 ended with `subtype=success`,
`terminal_reason=completed`, a complete reply and `is_error=true`, without an API error (the first on the day the CLI
went from 2.1.356 to 2.1.357; the two looked at in the transcript show nothing wrong). ccx said "marked this turn as
failed" and **did not merge the separate copy**: one session committed its finished work in such a turn. It would also
have held queued messages and stopped a workflow run; the log shows neither. The parser now takes such a turn as successful. Why the CLI sets the flag is
not known.

**A blocked merge was given up until that session's next turn.** Since 2026-12-25, 5 merges of separate copies worked and
8 were refused because the main checkout had uncommitted changes to the same files. The notice was git's first line,
"...the following files would be overwritten by merge:", without the files. A finished session has no next turn, so the
work stayed out: 7 typed messages in those two days only asked for a merge ("merge this", "are you sure this is on
master now?", "merge all of the unmerged worktrees"). Now the notice names the files, and ccx tries again whenever a
session's turn ends or a commit is made from the Git card, also after the session was closed. **Ask before merging** no
longer offers a merge that cannot work.

**Rules were removed for failures that were not theirs.** Both removals ever proposed as "the rule is not doing its job"
(both accepted) were counted on a signature without the failure in it: any failed `python` for a rule about unreadable
`mutations.xml` files, any "no such file or directory" for a rule about `cd`. 19 of 49 accepted CLAUDE.md lines have such
evidence. A rule is now called ineffective only when the same message recurs, or the same call is denied. The figures
shown for a change still count the broad matches.

**`rtk grep --glob`:** a proposal rejected with "should be ccx feature". The `# rtk` prompt line now says that it
has no `--glob`.

**Window stalls could not be placed.** Three since 2026-12-21 (1.3, 4.6 and 12.3 s), all with last step `pump`, which was
also what the log said for anything after it. The parts of `pump` are now named.

## Measured

- **Retro cost without MCP schemas:** the first retro since that fix wrote 20.0k tokens to the cache and cost $0.088; the
  three before it wrote 46.8k to 57.6k ($0.20 to $0.24). One run, and some earlier ones were as small, so not a result
  yet.
- **Calls refused because a hook rewrote them:** 28 (8 rewritten, 20 sent along with one), of 583 that rtk would rewrite.
  The rewritten share is 22 % (25 % before the prompt line said why), mostly bare `grep` (195), `cat` (160) and `ls`
  (133).
- **Bulk-output guard saves little:** 10 refusals. Of the 19 since 2026-12-12 outside audits, 603k characters were refused
  and up to 467k came from calls naming the same files among the next 12; in 8 of them that was more than was refused.
  Each refusal also costs a turn. No wrong refusal after the 2026-12-24 fix was found.
- **Other sessions' work:** 5.7 % of weighted tokens, commit and staging the largest part (84 of 179 flagged responses).

## Seen, not changed

- The separate copy that turns itself on for a busy folder was switched off by hand 7 of 26 times since 2026-12-21, and
  once the prompt had already gone out and was sent again. It stays on, because interference fell since it was built.
- 60 of 169 failed calls printed only an exit code of 1, mostly a last `grep` that found nothing. Retros already leave
  them out.
- An accepted removal can still have been wrong: **Revert** in the inbox puts the line back.
