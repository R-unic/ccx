# What the self-improvement loop has done (2026-12-29)

How obtained (no Claude usage): `cargo run --release -p ccx-workflow --example verdicts` and `--example failures` over
one user's inbox (84 proposals) and saved sessions, and that user's `improvements.json`, `ledger.jsonl`,
`ccx_tasks.json` and `checks.jsonl`.

## Accepted changes

| Verdict (CLAUDE.md lines and notes) | Count |
|---|---|
| Helped | 19 |
| Flat | 18 |
| Worse | 0 |
| Too few sessions, or the failure not seen before | 18 |
| Nothing a signature can follow | 5 |

- Before the fix made today, 6 rows read **worse**. None had its own failure in the rise (the same failure in 0 to 2 of
  30 sessions since): they counted any `python` failure or any big `.rs` read, which grew with the work. **Worse** now
  takes a rise of the very same failure.
- Removals: 8 of 8 proposed were accepted.
- No difference here shows that a change caused it: sessions differ, and recurring evidence favours a high "before".

## Retro cost

4 retros since MCP schemas were left out (2026-12-25): `cache_write` 20.0k to 23.0k tokens (46.8k to 57.6k before),
$0.088 to $0.109 each ($0.198 to $0.240 before).

## Checks

- A real retro proposed one (2026-12-29: a pattern over hand-written Python patch scripts). It was turned on, refused one
  call, and that session did not repeat it.
- **Make it a check** is offered for 8 failures in two projects whose CLAUDE.md line is still broken, 4 of them big reads
  of named files. A `Read` check matched on the path alone, so it would also have refused the ranged read the line asks
  for; one made from big reads now covers whole reads only.

## Recurring failures

"No such file or directory" was one failure in 10 of 40 sessions of one project, hidden whole by a proposal about one of
its causes. By the program that printed it: `grep` 4 sessions, `python` 3, and 3 where the excerpt no longer shows it.

## Tasks for ccx

The weekly check filed 3 (2026-12-28). Each has had a fix in the code since (Codex thread list, the session-start wait
warning, skipped merges). None was marked Done, and no retro has filed a task yet (2 have run since it could).

## Not used yet

No retro of a recurring failure or of an escaped bug has been run, and no line has been offered to every project and
taken.

## Codex retros and MCP servers

codex-cli 0.179.0: `-c mcp_servers={}` is merged with the configured table and turns nothing off.
`-c mcp_servers.<name>.enabled=false` does, checked with `codex mcp list`; an unknown name makes Codex refuse its
config. Not yet run with a real retro.
