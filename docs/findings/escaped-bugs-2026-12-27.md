# Escaped bugs traced on this repository (2026-12-27)

How obtained: `cargo run --release -p ccx-workflow --example escaped -- .` at `6c5fc93`'s working tree, on the saved
sessions of one user. No tokens. The repository was 22 days old, so only the three newest weeks have commits.

| Figure | Value |
|---|---|
| `fix` commits | 205 |
| Traced to the commit that wrote the removed lines | 188 (the rest only add lines, or remove only comments and the like) |
| Age of the fixed lines | at most 1 day: 64, 3 days: 112, 7 days: 151; median 45 h |
| Changes corrected within 3 days, newest week first | 20 of 148 (14 %), 6 of 69 (9 %), 41 of 309 (13 %) |
| Origin session found, newest 20 fixes | 19 (5 before quiet commits were matched by subject) |
| Trace time, nothing cached | 18 to 28 s |
| Session lookup, 20 commits among 568 session files | 4.4 s |
| One retro prompt (one case) | 28,000 characters |

Not measured: what a real retro of such a case costs, and whether its proposals get accepted.

Limits: the blame picks one origin per fix, the commit with most of the removed lines, and a fix that is a change of
mind reads the same as a bug. A commit whose message was passed in a file and printed no hash is not matched to a
session.
