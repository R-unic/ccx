# The bulk-output refusal of `cat` mostly did not keep the text out (2027-01-02)

How: a local script over every transcript under `~/.claude/projects` on one machine, no tokens. For each bulk-output
refusal it read the 15 tool calls that followed. A file counts as read whole again after the same command run again, a
`Read` of it without `offset` or `limit`, or a `cat` of it with no pipe.

| | `cat` of files | Transcript dumps |
|---|---|---|
| Refusals | 57 | 4 |
| Requests they were made in | 37 | 4 |
| Characters held back | 1,549k | 94k |
| Then read whole | 919k | 0 |
| Then read in ranges or searched | 367k | 0 |
| Every refused file read whole anyway | 24 | 0 |
| No refused file named again | 18 | 4 |

- The character counts are rough both ways: a later call's whole output is counted, other files in it included, and a
  search of a folder names no file, so is not counted.
- Of the 37 requests with a refused `cat`, 17 got 80 % or more of the held size back whole and 12 less than 20 %.
- Reading a small codebase whole is the plain case: three sessions of one project each lost a step and then read the
  same files, by running the commands again or one `Read` a file. In one, four `cat` calls of one message were refused
  and run again unchanged.
- The CLI bounds this by itself: the longest of 78,198 `Bash` results in those transcripts was 29,985 characters.
- ccx's own priced measure had the refusal barely ahead, before counting time
  ([earned](earned-2026-12-28.md): 1.40M input tokens saved for 1.24M spent on the extra steps).

**Change:** a `cat` of files is no longer refused. It runs, with one note a session on searching first. A transcript
printed whole is still refused: none of those four was fetched afterwards. Whether the note leads to narrower reads,
and what the change does to tokens and time overall, is not measured.
