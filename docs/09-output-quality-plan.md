# Output quality plan (Q-series)

Status (2026-12-06): **Q0.1 and Q0.2 built and committed** (`ccx-history/src/quality.rs`, the scanner, `ccx quality-report` in `filter_cmd.rs`, with a hook audit and exact cargo summary lines). Everything else (Token history section, Q0.3 counters, Q1 to Q5, spikes) is not built; see `01-findings.md` for what was ruled out and why.

Brainstormed 2026-12-06. Goal (see the headline goal in `00-milestones.md`): a *noticeable* quality difference against plain Claude Code, one that is measured and not asserted. Every item removes a wasted turn or a wrong answer. Items follow the house rules from `03-token-saving.md` and `read_dedup.rs`:

* **Failure bias:** any doubt means no output, and the tool call proceeds as it would without ccx.
* **Stateless hooks:** rebuild state from `transcript_path`, as read-dedup does. No new daemon.
* **Permissions unchanged:** a hook may *block with advice* or *add context*. It never answers `allow` for something that was not already allowed.
* **Opt-out per feature** in `settings.json`, default on once validated.
* **Validate on recorded sessions before keeping** (the read-dedup lesson: 0.5 % of reads qualified, so it is not a headline). Nothing here is a headline until Q0 numbers say so.

**Status (2026-12-06): measured, mostly not worth building.** Q0 is built (`ccx quality-report`), and its numbers
(`01-findings.md`, "Output quality measurement and verdicts") rank every event at 2 per 1,000 tool calls or less. Spike
S1 settled Q1.2 and Q4.1: on CLI 2.1.337 a failed-validation `Edit` fires no hook at all, so those cannot be hooks
(an edit-guard was built, tested and removed). Built from this plan: Q0.1, Q0.2 (with a marker-based hook audit) and Q2.1
(cargo summary line). Everything else below is parked until a measured event justifies it.

## Q0. Measure first (gates everything else)

Without a baseline none of the later items can be called a win, and the README's "validated on recorded sessions" rule applies.

* **Q0.1 Quality-event scanner** (`ccx-history`, offline, over the ~1,600 recorded transcripts). Count per session and per 1,000 tool calls:
  * `edit_miss`: Edit result containing "String to replace not found" or "not unique".
  * `stale_edit`: Edit/Write after the file changed on disk since the last Read (hash from transcript text vs disk, where possible; otherwise Read, Bash modification, Edit, Edit sequences).
  * `repeat_fail`: identical tool name and input failing twice in a row.
  * `wasted_read`: Read of a range already shown (the read-dedup population), and Read-after-truncated-output where the next call reads the omitted part.
  * `user_correction`: user turn that starts with, or contains a short negation or correction ("no", "wrong", "that's not", "undo", "I said").
  * `unverified_claim`: assistant text matching "tests pass|builds|compiles|clean" with no Bash `test`/`build`/`check` call in that turn.
  * `post_compact_violation`: user correction within 5 turns after a compaction.
* **Q0.2 Report.** A `ccx quality-report` command and a section on the Token history page: counts, rate per 1,000 calls, and the estimated tokens each event cost (the retry turn). Output: a table of which Q item addresses which event, ranked by cost. **Build order below is re-ranked by this table**; the order shown is the prior.
* **Q0.3 Counters in the ledger.** Each hook below records `fired`, `acted` (model behaved differently on the next call), and `bytes_saved` or `turns_saved` estimate, so the same page shows before and after. Reuse the "Saved by ccx" section and W6 friction-before-and-after.

Acceptance: report runs on all recorded sessions in under 60 s, with unit tests over synthetic transcripts (one per event type).

## Q1. Stop wrong edits (hooks on Edit/Write)

Wiring: generalise `SessionConfig.bash_hook` / `read_hook` / `prompt_hook` (`crates/ccx-session/src/session.rs`) into a list of `HookSpec { event, matcher, command, timeout }` merged into the one inline `--settings`. Keep the old fields as thin constructors so existing tests stay valid. New CLI entry points `ccx hook edit-guard`, `ccx hook post-edit`, dispatched next to `hook read-dedup`.

* **Q1.1 Stale-read guard** (`PreToolUse`, matcher `Edit|MultiEdit|Write`). From the transcript, find the last Read result for the file and compare its text with the file now.
  * Differs and the model did not make that change itself (no Edit/Write/Bash after the read that explains it): block with "`path` changed on disk since you read it (lines N-M differ). Re-read before editing." Include the first differing hunk in the message so the re-read can often be skipped.
  * Never read, or file new: no output. Same "already refused once, retry passes" rule as read-dedup (marker `[ccx edit-guard]`).
  * This is the concurrent-sessions case the owner hits (several sessions on one tree).
* **Q1.2 Edit-failure assist** (`PostToolUseFailure` if the CLI fires it for failed Edit; otherwise `PreToolUse` that dry-runs the match against the file). Dry-run is the safer design since it needs no new event: before the Edit, count occurrences of `old_string` in the file.
  * 0 matches: reply with the closest region (normalised-whitespace match, then longest common substring window) with line numbers and the exact text, and a note on CRLF/tab/indent differences if that is the cause.
  * More than 1 and no `replace_all`: list the match line numbers with 1 line of context each.
  * Exactly 1: no output (the common case costs nothing).
  * The reply is a block with a short, concrete message, so the model corrects in one turn instead of Read-then-retry.
* **Q1.3 Line-ending and BOM preservation.** Detect a CRLF file where `old_string` has LF only (the usual Windows mismatch). Include in Q1.2's diagnosis, and when a normalised match is unambiguous, say so: "matches if CRLF; retry with `\r\n`". Do not rewrite the model's call silently (`updatedInput` rewriting is possible, but it changes what the user sees approved; leave it as advice).
* **Q1.4 Post-edit syntax check** (`PostToolUse`, matcher `Edit|MultiEdit|Write`, `additionalContext`). Cheap parsers only, per extension, 2 s budget, skipped for files over 1 MB:
  * `.json` and `.toml`: parse in-process. `.rs`: `rustfmt --check --edition 2021` on that file only if `rustfmt` is on `PATH` (syntax errors only: treat a formatting-only diff as OK). `.py`: `python -m py_compile`. `.ts/.tsx`: skip unless a `tsc` project is configured (too slow per edit).
  * On failure return the parser's first error with line and column. On success or any doubt return nothing.
  * Settings: `post_edit_check` (default on), plus a per-extension skip list.

Validation: replay recorded `edit_miss` and `stale_edit` events from Q0.1 through the guards offline and report how many would have fired and what the next call was (did the recorded retry match what the hint would have said?). Then 3 real haiku runs per hook, as was done for the Bash hook, to confirm the CLI honours the reply format and still checks permissions the same way.

## Q2. Tool output that is more useful, not only shorter

All in `ccx-filter`, behind the existing `output_filter` setting, golden-tested in `fixtures/filter/<case>/` and with the existing "no error line is lost" check.

* **Q2.1 Actionable summary first.** For `cargo build|check|clippy|test`, prepend one line: `ccx: 3 errors, 5 warnings; first at src/foo.rs:42:9`, then the filtered output as today. For `cargo test`: `ccx: 212 passed, 2 failed (a::b, c::d)`. Parsers in `cargo.rs`; extend to `tsc`, `pytest`, `jest`/`vitest`, `go test`, `dotnet build` as filters are added (each only when fixture-recorded). Gate: summary must be derivable from the raw text exactly. Otherwise omit it.
* **Q2.2 Truncation that says what is missing.** Today the filter names the tee file. Extend the `[+N lines omitted]` marker: `[lines 201-4,300 omitted; contains 3 error-like lines at 812, 2210, 3999; full: <tee path>]`. Error-like lines are already kept; this is for the other signals (warnings, `panicked at`, `FAILED`). The model then reads the exact range with `Read` on the tee file instead of re-running the command.
* **Q2.3 Grep ranking.** Not a Bash wrap (Git Bash `grep` is excluded from wrapping, see 03 section 2.6). Instead a `PostToolUse` hook for the built-in `Grep` tool is unavailable to rewrite output, so scope this as a *prompt-side hint* (see Q5.2) plus, if the CLI exposes `updatedToolOutput` by then, a ranking filter. Spike first (Q6, S2); drop if not possible.
* **Q2.4 Diff-aware re-read.** Extend read-dedup: if the requested range was shown before and the file *changed*, and the changed fraction is under 30 %, refuse with the diff hunks (with line numbers on the new text) and the instruction "unchanged elsewhere". Only when the earlier read is still certainly in context (existing `MAX_DISTANCE`, compaction and subagent rules). Expect this to catch more than the 0.5 % that exact-match did; Q0.1's `wasted_read` count says whether it is worth building.

## Q3. Keep context correct over long sessions

* **Q3.1 Pinned facts ledger.** Per-session file `%APPDATA%\ccx\pins\<session>.json`: constraints and corrections. Sources, in order of precision: (1) explicit: the user types `/pin <text>` or presses a pin button on a message; (2) suggested: ccx proposes a pin when a user turn matches correction patterns ("don't", "never", "always", "from now on", "must"), shown as an inline chip the user accepts or ignores. No silent auto-pinning, because wrong pins are worse than none.
* **Q3.2 Re-inject after compaction.** A `SessionStart` hook with matcher `compact` (and `resume`) emits the pins as `additionalContext`. Hook is stateless, reading the pins file by session id.
* **Q3.3 Drift check.** After a compaction, compare the new summary text with each pin (keyword overlap). Missing pins are simply re-injected by Q3.2, and the UI marks "N constraints restored after compaction" in the run caption, so the effect is visible.
* **Q3.4 Stale-context warning.** A `UserPromptSubmit` hook (the same infrastructure as `new-session`) that lists files read earlier in the transcript that now differ on disk, capped at 5, only when older than 20 turns, as `additionalContext`: "`a.rs`, `b.rs` changed since you read them." Skip for files the model itself edited (it knows). This extends Q1.1 from "at edit time" to "before the model reasons from a stale memory".

## Q4. Catch problems after the fact

* **Q4.1 Repeat-failure interrupt.** `PostToolUseFailure` (or a `PreToolUse` check against the transcript, if that event is unavailable): when the identical tool name and input failed immediately before, block with "this exact call just failed with: <first line>. Change something before retrying". Marker `[ccx repeat-fail]` and a pass-on-second-ask rule so it can never wedge a session.
* **Q4.2 Claimed-vs-ran marker.** UI only, no model context: when an assistant message claims tests pass or the build is clean and the turn had no matching Bash call (or the matching call exited non-zero), show a small caption chip "no test run this turn". Costs nothing in tokens. Patterns are deliberately conservative, since a false chip is noise. Measure false-positive rate on recorded sessions before enabling by default.
* **Q4.3 Quality metrics in retro.** Feed the Q0.1 event counts into the retro-to-inbox loop and the W6 before-and-after view: "edit misses per 1,000 calls: 14 before, 3 after enabling edit-guard". This is the number that goes in the README's Output quality section.

## Q5. Better inputs

* **Q5.1 Prompt-time context injection.** When a user message names a file (`@file` mentions already resolve), a symbol, or a path that exists, attach an outline: `fn` / `struct` / `impl` names with line numbers (use `ccx-index`, which already indexes files), capped at 40 lines, only for files over 300 lines. The point is that the model's first `Read` can use an exact range instead of reading blind, or grepping then reading. Opt-in per message with a visible chip, so the user sees what was added and context is never silently inflated. Measure: tokens per task before and after on recorded prompts.
* **Q5.2 Tool-use hints in the system prompt.** The `append_system_prompt` slot already carries the exit-code and line-range advice. Add 3 short lines driven by Q0.1's top events (for example "Grep with `-n`, then Read the exact range", "Edit: copy `old_string` from a fresh Read"). Re-measure; drop any line whose event rate does not fall (prompt text is not free).
* **Q5.3 Plan-versus-diff check.** When a plan card was approved and the turn ends, compare files named in the plan with files edited; show "plan listed 3 files; 7 were edited (4 not in plan)" in the run caption. UI only. Cheap, and it surfaces scope creep without a hook.

## Q6. Spikes (do before the dependent items; 1 day total)

| ID | Question | Decides |
|---|---|---|
| S1 | Does the installed CLI fire `PostToolUseFailure`, and does `additionalContext` reach the model on Edit failure? | Q1.2 and Q4.1 design (post-event vs PreToolUse dry run) |
| S2 | Can a hook replace built-in tool output (`updatedToolOutput`), or only add context? | Q2.3 |
| S3 | Does `SessionStart` with matcher `compact` fire, and is its `additionalContext` kept after compaction? | Q3.2 |
| S4 | Hook latency per call on Windows (process spawn of `ccx.exe`)? Budget: under 40 ms p95 for hooks on every Edit. | Whether hooks can stay out-of-process or need a resident helper |
| S5 | Does a blocked Edit still count toward permission prompts or the user's `allow` rules? | Q1 wiring safety |

Record results in `01-findings.md`. If S4 fails, the Edit hooks share one process invocation (`ccx hook edit`) that does Q1.1, Q1.2 and Q1.3 together.

## Order

1. **Q0** (measure) and **S1-S5** (spikes). Output: ranked event table.
2. **Q1.1 + Q1.2 + Q1.3** (one `edit` hook), then **Q2.2** (small change to an existing marker).
3. **Q4.3** wired into the report, then **Q1.4**, **Q4.1**.
4. **Q2.1**, **Q3.1-Q3.3**, **Q2.4** if Q0 shows enough `wasted_read` events.
5. **Q3.4**, **Q4.2**, **Q5.x** last (value depends on what Q0 shows; the UI-only ones are cheap and can slip in anywhere).

## Definition of done (applies to every item)

No Q item is finished, and none is described in the README as a gain, until all five hold:

1. **Unit and golden tests** pass (see Testing below), including every doubt case that must produce no output.
2. **Offline replay** over the recorded sessions: how often it would have fired, and for hooks, whether the recorded next call shows the hint would have helped. Numbers go in `01-findings.md`.
3. **Real-run check** (haiku, 3 runs minimum) that the CLI honours the reply format and permissions behave as without ccx.
4. **Live counters** (`fired`, `acted`, `turns_saved` or `bytes_saved`) recorded in the ledger, and a before and after comparison on the Token history page using the Q0 event rates.
5. **A written verdict** in `01-findings.md`: kept on by default, kept opt-in, or removed, with the figures. A feature that did not pay off is recorded as such (as read-dedup was).

### Per-item measurement and acceptance

| Item | Metric (from Q0 events or ledger) | Test that proves it | Keep-on-by-default threshold |
|---|---|---|---|
| Q0.1 scanner | Event counts match hand-labelled sample | 20 hand-labelled transcripts per event type; precision and recall reported | Precision at least 90 % per event, or the event is reported as "approximate" |
| Q1.1 stale-read guard | `stale_edit` per 1,000 calls | Synthetic transcripts: changed, unchanged, own-edit, never-read, retry-passes | Fires on at least 80 % of replayed true `stale_edit` cases; under 2 % blocks that the model retries unchanged |
| Q1.2 edit-failure assist | `edit_miss` per 1,000 calls; turns from miss to a successful edit | Table tests: 0, 1, many matches; CRLF; tabs vs spaces; near-miss | Median turns to a successful edit after a miss falls from the recorded figure to 1 |
| Q1.3 CRLF and BOM | `edit_miss` where the cause is line endings | Fixtures with CRLF, LF, mixed, BOM | Diagnosis correct on every fixture |
| Q1.4 syntax check | Edits followed by a fix-up edit within 3 turns | Per-extension good and bad files; timeout case; missing tool case (must be silent) | Under 40 ms added p95 when it passes, and no false failure on the repo's own files (run it over this repo) |
| Q2.1 summary line | Turns spent re-running or re-reading to find the first error | Golden fixtures; summary equals a count derived independently from the raw text | Zero mismatches against the raw text across all fixtures |
| Q2.2 omitted-range marker | Re-runs of the same command after a filtered result | Golden fixtures; line numbers in the marker verified against the tee file | Marker ranges and error-line numbers exact in every fixture |
| Q2.4 diff-aware re-read | Share of reads qualifying (exact match was 0.5 %) | Replay over all recorded sessions; unit tests for the changed-fraction cutoff | Qualifying reads at least 2 % of read tokens, otherwise opt-in only |
| Q3.1-Q3.3 pins | `post_compact_violation` per compaction | Synthetic compaction transcripts; a recorded long session replayed with and without pins | Violation rate falls in replay; zero pins injected when none exist |
| Q3.4 stale-context warning | `stale_edit` and wrong-answer corrections after long gaps | Table tests on gap length, own-edit exclusion, cap of 5 | Added context under 150 tokens on average per prompt, and the net token effect is not negative |
| Q4.1 repeat-fail interrupt | `repeat_fail` per 1,000 calls | Synthetic repeat, changed-input, third-attempt-passes | Under 2 % of interrupts are followed by an unchanged retry |
| Q4.2 claimed-vs-ran chip | `unverified_claim` shown vs confirmed by hand | Labelled sample from recorded sessions | False-positive rate under 10 % |
| Q4.3 retro metrics | Before and after rates are displayed | Unit tests over the aggregation; a fixture session pair | Numbers agree with `ccx quality-report` |
| Q5.1 outline injection | Tokens per task and first-Read precision | Prompt replay on recorded prompts, injected vs not | Net tokens per task lower, or first-read range hits higher, with a stated margin |
| Q5.2 prompt hints | Rate of the event each line targets | A/B across comparable sessions, one line at a time | Remove any line whose event rate does not fall |
| Q5.3 plan-vs-diff caption | Share of approved plans where edits left the plan | Unit tests on plan parsing and edited-file sets | No false caption on the recorded sessions that did follow their plan |

### Measurement methods

* **Before and after, honestly:** capture each event rate for a baseline period with the feature off (`settings.json` flag), then with it on, per 1,000 tool calls and per session, and report the sample size. Do not claim a gain from fewer than 200 qualifying events or fewer than 30 sessions; say "not enough data" instead.
* **Replay, not guesswork:** the scanner and each hook are run over the same recorded transcripts, so a number can be reproduced with one command (`ccx quality-report --replay <hook>`).
* **Cost side as well as benefit:** every item reports its own overhead (hook latency, added context tokens, false blocks). A feature whose overhead exceeds its measured saving is removed.
* **Regression guard:** the Q0 event rates for the whole table are re-run on a fixed sample set in CI or before each release, and a rise above a stated tolerance fails the check.

## Testing

* Pure logic lives in `ccx-filter` or new modules in `ccx-app` with no I/O (as in `read_dedup.rs`: payload in, `Option<Value>` out), so each hook is table-tested with synthetic transcripts and files.
* Each hook gets: a fires case, a does-not-fire case for every doubt condition, a "retry passes" case, and a malformed-payload case (must output nothing and exit 0).
* Filter changes use golden fixtures recorded from real output, with the existing no-lost-error assertion.
* Per hook, a `--mock` end-to-end check that the inline `--settings` object has the right shape (as `prompt_hook_joins_the_one_settings_flag` does).
* Before keeping any item: the offline replay from Q1's validation paragraph, plus real runs, and the result goes in `01-findings.md` whether it paid off or not.

## Risks

* **A hook that blocks wrongly costs a turn.** Mitigation: failure bias, retry-passes rule, per-feature opt-out, and Q0 counters that show `acted` rate; any hook whose blocks are retried unchanged more than 30 % of the time is turned off by default.
* **Latency on every Edit.** Mitigated by S4 and a single combined process.
* **Pins going stale or wrong.** No auto-pin; user can list and delete pins; pins are per session.
* **Added context costing more than it saves** (Q3.4, Q5.1). Capped sizes, chips that show what was added, and tokens-per-task measured before they stay on.
* **CLI contract drift.** Every hook reply format is covered by an S-spike result and a mock shape test; the "As built" notes record the CLI version verified.
