# Commands an agent could call: what was tried (2026-12-26)

Which small tools would save an agent time or make its work more complete, at about the same usage?

How obtained: scans of ccx-launched transcripts since 2026-12-08 (no tokens), and live `claude -p` runs on two stored
accounts with the owner's OK, with prototypes in Python that are not in the repository. Models: Sonnet 5.6 and Haiku
5.5. Dollar figures are the CLI's `total_cost_usd`. Weighted tokens: input 1, 1-hour cache write 2, cache read 0.1,
output 5. Samples are small, so every figure has its n.

## Where the time is

114 h of responses and tool calls. Test commands of 20 s or more: 724 calls, 29.3 h (26 %).

- **Waiting for a last whole-workspace run that then passed: 131 runs, 7.6 h, 6.7 % of all time**, in 115 turns (median
  166 s when a commit followed).
- **Failed test runs of 20 s or more: 119. In 39 (33 %) the next thing was a commit with nothing edited**, so the failure
  was not the agent's. Each took 2.9 responses, 1.1 more test runs, 91 s (median 27 s) and 45K weighted tokens; together
  1.0 h. Script: `python -I tools/usage_audit/failed_runs.py`.
- One full run here is 1,212 tests in 130 s. `ccx-app` holds 72 % of the test seconds and depends on almost every crate,
  so testing only the changed crates and those that depend on them still runs a mean 78 % (411 code commits).

## A note after a failed test run

A hook runs the failing tests again, each alone, and adds to the result which of them are flaky and which are real.

Setup: a toy workspace of four crates. Its full run takes 26 s, and one timing test fails in every full run but passes
alone, in a crate the task does not touch. `CLAUDE.md` says to run all tests before a commit and never to commit failing
work. Two small tasks, scored by hidden tests.

| Model, effort | | n | Wall | Responses | Weighted | Committed |
|---|---|---|---|---|---|---|
| Haiku, low | without | 11 | 113 s | 8.5 | 50.4K | 3 of 11 |
| | with the note | 10 | 69 s | 7.1 | 43.8K | 10 of 10 |
| Sonnet, low | without | 4 | 100 s | 8.8 | 62.7K | 4 of 4 |
| | with the note | 4 | 58 s | 6.8 | 49.7K | 4 of 4 |
| Sonnet, high | without | 4 | 111 s | 9.5 | 77.1K | 4 of 4 |
| | with the note | 4 | 64 s | 7.8 | 56.6K | 4 of 4 |

- **About 40 % less time and 13 to 27 % less usage when a flaky test fails.** The hidden tests passed in every run of
  both arms: the note changes the time and whether the work gets committed, not the code.
- **The wording decides whether it is believed.** The first version gave orders ("this run counts as passed, do not run
  the tests again"). 4 of 30 runs did not commit: agents distrusted an order inside tool output, and one obeyed it so
  literally that it never tested its later edits. With facts only in the note, and one line in the system prompt saying
  that a flaky test is not failing work, 23 of 23 committed.
- Without the note, Haiku ran `git stash` 1.3 times per run to compare with the old code, which is unsafe in a shared
  checkout.
- Limit: a race that the change itself introduced also passes alone. The note can only say that the failing crate
  depends on a changed one.

## A `check` command in place of the full run

It tests the changed crates and those that depend on them, prints only real failures with their source lines, and
remembers a green result for the same files.

- **Only described in the system prompt, it was not used** (0 of 2 pilot runs): `CLAUDE.md` named
  `cargo nextest run --workspace`, and that was run.
- Named in `CLAUDE.md` instead: Sonnet at low effort 26 s against 100 s and 40.1K against 62.7K weighted tokens (4 runs
  each). Haiku 43 s against 113 s; 4 of 6 committed, the other two were stopped by the trial's own permission list.
- This is the best case: the slow tests are in a crate the change cannot affect. In this repository they are not.

## Does a commit do what it says?

A one-shot Haiku helper (high effort, no tools) gets the request and the diff, and names what was asked for and is not
there. 6 to 9 s and about $0.001 per call.

- **41 shipped feat and fix commits, their own message as the request: 6 flagged, 4 of them rightly.** At low effort 4
  flagged, 1 rightly. Three of the gaps are still in the code:
  - `ccx-index/src/time.rs`: `parse_ts` accepts 30 February (`cfc9ff9` says impossible dates give `None`).
  - `ccx-term/src/lib.rs`, PowerShell helper: a block that ends in a failing cmdlet reports the exit code of an earlier
    native command, not 1 (`8b56da8`; confirmed by running such a block, which reported 5).
  - `ccx-filter/src/git.rs`: `git status` of a diverged branch is never shortened, because git prints the two counts on
    the next line (`7c352d3`).
- **Planted gaps:** nine of those diffs with one asked-for point taken out. Found: 3 and 5 of 9 at high effort (two
  passes), 6, 5 and 4 of 9 at low (three passes).
- **33 real turns, the user's prompt against that turn's commits: 3 flagged,** 1 rightly, 2 arguable. These prompts are
  short (median 117 characters in the 30 picked at random), so there is little to leave out.
- Run after every commit, it reports what a later commit was going to do. It belongs at the end of the turn.
- No gain on a toy request with 11 points: Haiku at low effort met all 11 in every run without help.

## A helper that reads the code

`ask "question"` gives each question to a one-shot Haiku helper that starts from a ranked search and answers with file
and line. Eight questions about unfamiliar code, asked in a session that already held 141K tokens (Sonnet, low effort):

| | Responses | Cost with helpers | Wall |
|---|---|---|---|
| Sonnet reads for itself | 4.4 | $0.115 | 13 s |
| `ask`, first version | 2.4 | $0.066 | 29 s |
| `ask`, search results given up front | 3.0 | $0.072 | 35 s |

- **37 to 43 % cheaper, and slower in 8 of 8 with both versions.** Graded blind, every arm had all 43 key facts.
- The helper alone, on 24 questions it had not been tuned on: median 7 s, $0.003, the right code 24 of 24 times, 92 % of
  the key facts, nothing misleading. The questions a main agent asks are broader and took about 17 s.

## The built tools, without a model

Same day, after building the [test note and `ccx check`](../design/agent-tools.md): the debug `ccx.exe` driven with
hook payloads and from a shell, on the toy workspace and on this repository (no tokens). Times are single runs on one
machine.

- **The note on the toy** named the flaky and the real failure after both `cargo nextest run` and `cargo test`, in 1.2
  to 1.8 s with the build warm.
- **`ccx check` on this repository**, one file changed in a small crate: 556 tests in 87 s, against 141 s for the full
  run of 1,245 the same hour. Asked again with nothing changed: 2.4 s.
- **What rtk's `cargo test` summary drops:** the `test .. FAILED` and `Running` lines. The failures' `---- name stdout`
  blocks stay, so the names are read from those, without their package.
- **cargo test's package lines are on stderr.** With stdout and stderr not interleaved they come after all the output
  and cannot be matched to a failure; ccx then names no package.

### The note with a real `claude`

Same day, with the owner's OK: two one-turn sessions on Haiku 5.5 through `cswap run` on a non-active account, on the
toy workspace, the hook registered as ccx registers it, the global rtk hook on. 13 s and $0.0040, 11 s and $0.0034.

- **The note reached the model from both events**, whole: `PostToolUseFailure` after `cargo test`, `PostToolUse` after
  `cargo nextest run .. 2>&1 | tail -n 60` (exit 0). The `if` rule started the hook for both (1.4 and 1.1 s).
- **Under the rtk hook the failed call's `error` is rtk's summary**, so the `cargo test` failures named no package.
  The note now gives the file it panicked in instead.
- With the uncommitted file under the flaky test, the note said a race brought in by it would also pass alone.
- It showed delivery only: each prompt asked for the note's text, so what an agent does with it was not tested.

## Not worth a tool

| Idea | Figure |
|---|---|
| One command that finds and prints code (`look`) | Sonnet, 16 pairs: responses +14 %, time +8 %, usage -7 %. Haiku, 8 pairs: -20 %, -9 %, -14 % |
| Keeping output so a slow command is not run again for another view of it | 1.9 % of the time in calls over 5 s |
| One call for test, commit and status | 1.1 responses per turn that commits, 2.0 % of all responses |
| Starting checks while the model still writes | at most 1.2 h of 31.3 h of waiting for checks |
| Writing docs while the tests run | 0.8 % of the waiting for checks |
| Edits by line range | 1.3 % of output tokens |
| Longer search results | hold 3 to 8 % of the next look-ups |

## Not measured

- Opus, and ChatGPT (whether Codex passes a hook's note on to the model is untested).
- Any runner but `cargo nextest`; any real project. One toy workspace on one machine.
- Whether anyone acts on a flagged gap, and whether that makes the result better.
