# Speed plan (V-series): finish tasks sooner

Brainstormed 2026-12-06. Status: **V0.1, V0.2 and V2.3 built; V0 and spikes S-V1, S-V2 measured 2026-12-06 (see `01-findings.md`, "V-series and M6 measurements").** Goal (headline goal in `00-milestones.md`): a *noticeable* cut in wall-clock time from "user presses Enter" to "task done and verified", against plain Claude Code. This is not `10-multi-session-efficiency-plan.md` (CPU and RAM of ccx itself), `03-token-saving.md` (tokens) or `09-output-quality-plan.md` (wrong edits). It overlaps them only where a saved token or a saved retry is also saved time; those items are cross-referenced, not repeated.

House rules from `03` and `09` apply: failure bias (any doubt means do nothing), permissions are never widened silently, every feature has a setting, and nothing is a headline until measured on recorded sessions.

## Where the time goes (hypotheses, to be checked by V0)

A turn's wall time is the sum of: **(a)** model generation (output tokens divided by tokens per second, reasoning included), **(b)** time to first token (prefill, worse on a cold cache), **(c)** tool latency (builds, tests, slow shell start), **(d)** human wait (permission prompts, questions, nobody looking at the session), **(e)** retries and detours (`09` events), **(f)** serial round trips that could have been parallel. Plain Claude Code pays all six. ccx can only attack the ones it can see or steer, so V0 ranks them first.

## V0. Measure first (gates everything else)

* **V0.1 Time-breakdown scanner** (`ccx-history`, offline, over the recorded transcripts; timestamps are in each event). Per turn and per session: generation time, time to first token, per-tool latency (by tool and by command prefix for Bash), permission wait (permission request to decision), idle wait (assistant done to next user message), and the count of consecutive single-tool turns whose calls were independent (serial candidates for parallelism).
* **V0.2 Report.** `ccx speed-report` plus a section on the Token history page: share of wall time per bucket, top 10 slowest Bash command prefixes, median and p95 permission wait, median time to first token warm against cold. The **order below is re-ranked by this table**.
* **V0.3 Live turn timer.** The turn card already shows elapsed time; add the same breakdown live ("2.1 s thinking, 14 s cargo test, 41 s waiting for you"). Users act on what they can see, and it is the baseline for every item below.

Acceptance: report runs on all recorded sessions in under 60 s, with unit tests over synthetic transcripts, one per bucket.

## V1. Remove human wait (suspected largest, ccx can act directly)

* **V1.1 Pending-attention alerts.** A session blocked on a permission, a question or a usage limit while another session or another window is in front must be loud: tray badge, taskbar flash, optional toast, optional phone push through the Remote Control path. Measure the median blocked time before and after. Check what already exists first (`06-multi-session.md`, unread dots) and only add the gaps.
* **V1.2 Allow-rule suggestions from history.** From recorded approvals, find tool calls the user approved every time (same tool and command prefix, 10 or more times, zero denials) and offer one click to add the exact allow rule to the project's `settings.json`. Never auto-add; the user clicks, the rule is shown verbatim. Shows "would have saved N prompts and about M minutes this month".
* **V1.3 Batch review.** When a turn raises several permissions in a row, show them as one list with Approve all / per-item, instead of one modal per call. Same decisions as before, fewer round trips.
* **V1.4 Queue and continue.** Enter while busy queues the message (X1 in `05-feature-plan.md`); make sure it is the default and that it never waits for the turn to end before the user can type the next instruction. Add "send now, interrupt" next to it.
* **V1.5 Question stalls.** A turn ending on `AskUserQuestion` or a plain trailing question counts as blocked (V1.1 alerts), and the options are answerable from the notification when the toast API allows it.

## V2. Cut generation time (output tokens are the slowest resource)

* **V2.1 Terse-output profile.** `--append-system-prompt` with a short rule set (no recap of the diff, no restating the request, no closing summary beyond what changed and what to check). Measure output tokens per turn and the `user_correction` rate before keeping it, because shorter must not mean worse (`09` quality gate). Setting: off, standard, terse.
* **V2.2 Effort steering.** Show and set reasoning effort per session, and suggest a lower level for turns whose recorded history shows small edits and short thinking, and a higher level when `repeat_fail` rises. Suggest only; never change it silently mid-task.
* **V2.3 Fast mode surface.** Expose the existing `/fast` toggle as a per-session chip with the measured tokens per second next to it, so the user sees the gain and the price difference.
* **V2.4 Small-model routing.** Titles, summaries, the Explore subagent and compaction summaries on a smaller model through a setting (also listed in `10` step 8; keep one implementation). Report quality via `user_correction` on the affected turns.

## V3. Cut time to first token

* **V3.1 Pre-warmed process.** After startup and after each "new session" click, keep one idle `claude` process ready with the chosen cwd and flags (cost: one idle process, within `max_live`) so the first prompt does not pay process spawn, MCP server start and hook load. Measure Enter-to-first-token, cold against pre-warmed. Drop it if the saving is under 300 ms.
* **V3.2 MCP and hook start cost.** Per-server start time in the session header; flag servers that add over 1 s to startup and are unused in the last 20 sessions (suggest disabling for this project, never disable silently). Hook process cost is gated by `09` S4 (under 40 ms p95).
* **V3.3 Cache discipline.** Keep the prefix stable (system prompt, tool list, memory) so the cache is not invalidated, show "cache cold, next turn re-reads N tokens, about T s" before sending, and compact or keep-warm per X9.3 when that is faster than the cold read. Cross-reference `03` section 4 and `01-findings.md` (resume reads the warm cache within the TTL).

## V4. Cut tool latency

* **V4.1 Slow-command table.** From V0 data, list the slowest recurring Bash prefixes per project (for example full `cargo test`, `cargo build` on the wrong target dir, `npm install`). Offer per-project hints ("test one crate: `cargo test -p ccx-filter`") as a memory line the user approves, so the model picks the cheaper command next time.
* **V4.2 Long commands off the critical path.** When a Bash call runs longer than 20 s with no output, show a "run in background" action that returns control to the model with the log path, so independent work continues. Needs a spike (S-V1 below): does the CLI protocol allow it without breaking the tool result contract?
* **V4.3 Shell start cost.** Measure Git Bash and PowerShell start time per call on this machine (profile loading). If over 150 ms, document the fix (`-NoProfile`, trimmed rc file) in the setup notes instead of building anything.

## V5. Cut serial round trips

* **V5.1 Parallelism nudge.** A one-line `--append-system-prompt` rule: "issue independent tool calls in one message". Validate on recorded sessions with the V0.1 serial-candidate count before and after.
* **V5.2 Prefetch in results.** Where a result nearly always triggers the same follow-up (Grep hit then Read of that range, test failure then Read of the failing file and line), append a small related excerpt to the result through the existing PostToolUse hook. Shared mechanism with `09` Q2; build once.
* **V5.3 Multi-session fan-out.** For independent subtasks, one-click "run these N in separate worktrees" using the existing multi-session machinery, with a merge-back summary. Wall time then approaches the longest task rather than the sum. Needs worktree handling per `EnterWorktree` semantics and a conflict check before merge, so scope as a spike first.

## V6. Spikes (one day total, before the dependent items)

| # | Question | Decides |
|---|---|---|
| S-V1 | Can a running Bash call be detached and the turn continued over the stream-json protocol? | V4.2 |
| S-V2 | Median Enter-to-first-token, cold process against pre-warmed, on this machine | V3.1 |
| S-V3 | Can the toast API carry action buttons for permission and question replies? | V1.1, V1.5 |
| S-V4 | Does a terse system-prompt append change `user_correction` on 20 recorded prompts replayed? | V2.1 |

## Order (prior, replace with the V0.2 ranking)

**V0.2 result, 2026-12-06:** model time 52%, tools 27% (14 h of it is human prompts), human wait 21%. Human wait is *not* the biggest bucket, so V1 drops below V2 and V3. Re-ranked: (1) V2.1, V2.2, V2.3 (generation is half the wall time), (2) V3.1 (S-V2 measured a 1.46 s saving per cold first prompt, keep), V4.1 and V4.2 (S-V1 says detaching works; Bash is 136 h, led by `python`, `gradlew`, `dotnet test`, `cargo test`), (3) V5.1 (4,517 serial read-only pairs), (4) V1.1, V1.2, V1.3. V2.3 is built but its gain is unmeasured: this account has extra usage disabled.

1. V0 (measure), S-V1 to S-V4.
2. V1.1, V1.2 (human wait is the likeliest biggest bucket and fully inside ccx).
3. V5.1, V2.1 (one-line steering, cheap to A/B).
4. V3.3, V3.1, V4.1.
5. V1.3, V2.2, V2.3, V5.2.
6. V4.2, V5.3, V2.4 (need spikes or more design).

## Definition of done (every item)

* Names the V0 bucket it attacks and shows that bucket's before and after on recorded sessions or a scripted run (`tools/measure.ps1` style), median and p95.
* Reports its own cost: added tokens, added latency, extra processes. If the cost exceeds the measured saving, the feature is removed.
* Setting to turn it off; default on only once validated. Nothing here widens permissions without a user click.
* Tests: synthetic-transcript unit tests for scanners and suggestion logic, mock-claude scenarios (`MOCK_CLAUDE_SCENARIO`) for queue, batch review and background-run behaviour.

## Risks

* **Terse output hurts quality.** Gate on the `09` correction rate; revert if it rises.
* **Allow-rule suggestions normalise unsafe approvals.** Suggest only exact prefixes with zero denials, never shell metacharacters or write-outside-project patterns, always a user click.
* **Pre-warmed process costs RAM** against `10`; count it in the `max_live` cap and measure.
* **Fan-out merges conflict.** Worktrees plus a conflict check, and fall back to sequential if overlap is detected.
* **Guessing instead of measuring.** Every ranking above is a prior until V0.2 exists.
