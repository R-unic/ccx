# Self-improvement: next steps (planned)

Gaps in [the loop as built](../design/automation.md#w6-self-improvement-loop), from the inbox of one user (46 proposals
read 2026-12-12, 82 on 2026-12-27). None is built or measured. In suggested order.

On 2026-12-27 most of what the loop learned from was tool trouble, and most of what it produced was one kind of change:
187 of 218 evidence items were failed calls, big outputs or refetched outputs (3 were corrections or interrupts), and 64
of 82 proposals were CLAUDE.md lines, with no skill edit or allow rule and one workflow. S8 to S11 and S15 are about
better evidence, S12 to S14 about better changes. Retros have room to cost more: the 17 in the ledger came to $2.95,
against $3,967 for turns.

S2 and S3 (measuring the targeted failure, retiring rules) are built; open for them: tune the thresholds once 10+
changes have a verdict, and see how many removals get accepted.

| # | Idea | Evidence | How | Done when |
|---|---|---|---|---|
| S1 | **"This is ccx's job" as an outcome.** A retro may file a `ccx_feature` proposal, and Reject gets a "should be a ccx feature" button. Either one becomes a task in ccx's own [backlog](backlog.md) with the evidence attached | 7 of 13 rejections say it belongs in ccx (3 on 2026-12-12); the retro can only offer CLAUDE.md lines, rules, notes, workflows and skill edits, so the request ends as free text | A new proposal kind and a task file; offered only when ccx's checkout is known. Text stays data: a person starts the task | A rejected line reaches a task without retyping it |
| S8 | **ccx audits itself weekly.** A local scan of ccx's own records files anything unusual as a ccx task (S1) | The hand-run audits found what a retro cannot see, since a retro sees one session's tool calls: 22 good turns marked as failed, 8 refused merges against 5 that worked ([2026-12-26](../findings/retro-audit-2026-12-26.md)) | No tokens: the log, guard refusals and turn results of the last 7 days against the 7 before | It reports the two problems above when run on the records of those days, and a quiet week files nothing |
| S9 | **Learn from escaped bugs.** Trace each `fix` commit to the commit and session that wrote the broken lines, and give a retro the request, the diff and the fix: what would have caught it? | 55 of 137 traceable `fix` commits here changed lines at most 3 days old, though some of those lines had only been moved | `git blame` on the lines a fix removed, ignoring moves; the share of work fixed within days is also a quality trend, and each case can become a [benchmark](../design/benchmark.md) task | A proposal from an escaped bug is accepted, and the trend shows in the view |
| S10 | **Learn from your answers.** A choice you keep making becomes a preference line, so Claude asks less and guesses better | The recommended option was taken in about 153 of 363 questions (answers with several choices are counted roughly); questions are 19 of 120 recorded turn hours, time away included | Count the questions and answers in history (no tokens), add the repeated ones to the retro's evidence | Fewer questions per turn in a project, with no more corrections |
| S11 | **Trial period for a rule.** A new rule goes to every other session through ccx's own prompt addition, and joins CLAUDE.md only if those sessions fail less | The before/after figure is [unreliable](../findings/improvement-measure-2026-12-11.md): a baseline is taken at a spike. Two groups over the same days do not have that flaw | Sessions are assigned by their id; the [signature](../design/automation.md#w6-self-improvement-loop) of the failure is counted in both groups. A rare failure gets no verdict and stays the user's call | 5 rules have a verdict from both groups |
| S12 | **Merge rules that say the same thing** | Three lines in this repository's CLAUDE.md only list files too big to read whole, and every response carries them | A "merge" proposal that replaces several accepted lines with one; for big files, a size note from ccx when the file is read, which cannot go stale | CLAUDE.md gets shorter and the failures behind the merged lines do not return |
| S13 | **Learned file map.** For a new task, name the files that similar past tasks read and changed | A median of 19 tool calls up to and including the first edit (1,465 sessions, all projects). One fixed list would not do: no file is opened before the first edit in more than 23 % of sessions in the two busiest projects | Replay first, no tokens: predict the files from the prompt of past sessions and compare with what they edited. Build only if that works | Fewer calls before the first edit, in paired runs |
| S14 | **Every guard and filter must earn its place.** Each records what it saved and what it cost, and proposes its own removal | In 8 of 19 bulk-output refusals Claude then fetched more than was refused ([2026-12-26](../findings/retro-audit-2026-12-26.md)) | The rule of retiring CLAUDE.md lines, applied to ccx's own features, filed through S1 | One feature is changed or removed because of its own figures |
| S15 | **A retro per failure, not per session.** Once a failure has hit several sessions, one retro gets every example of it | 2 of 13 rejections say "not enough evidence" | Start from the recurring signatures that are already counted; the session retro stays for corrections and interrupts | More of its proposals are accepted than of session retros |
| S4 | **Escalate a rule that is ignored** to a check ccx runs itself: a user-approved pattern over a tool call that warns or refuses once, with the rule's text | A retro line was added because an existing read-first rule was still broken (3 failed edits) | Declarative patterns only (tool, regex, message), run by ccx's existing hooks; never a shell command. Count the refused turns against the failures avoided, and drop patterns that do not pay | A repeat offence is stopped before it runs, with an off switch per pattern |
| S5 | **Give accepted notes something to do:** "Start a session for this" or "Add to backlog" | 5 accepted notes changed no file and started no work | A button on the note; the prompt is the note and its evidence | No accepted note is left without an action or a "done" |
| S6 | **Promote what several projects learn.** The same proposal in 2 or more projects is offered as a line in ccx's own prompt addition for this user | Lessons stay in one CLAUDE.md, and the global one is never a target | Matched on the [signature](../design/automation.md#w6-self-improvement-loop) of the failure; stored by ccx, shown and removable in Settings | A second project does not have to fail first |
| S7 | **Mine long successful routines, not only failures.** A run of the same calls repeated across sessions is proposed as one script or workflow | Signals only record friction, huge outputs and repeated instructions, so a routine that always works and takes 6 turns is never seen | Count repeated command-shape sequences in history (no tokens), add the top ones to the retro's evidence | A proposal removes whole turns, shown by turn counts before and after |

Unmeasured, from the [2026-12-25 audit](../findings/retro-audit-2026-12-25.md):

- What a retro costs without MCP schemas: compare `cache_write` on the `retro` lines of `ledger.jsonl` before and after
  2026-12-25 (10 of the last 14 were 49k to 58k tokens). Done when 5 retros have run since
  (the first wrote 20.0k tokens, $0.088).
- Whether the cleaned evidence gets more proposals accepted, and whether the suggestion thresholds still fit now that
  searches that found nothing are not failures (they were checked with those counted).
- A `codex exec` retro still starts the MCP servers of the user's Codex config: find a way to leave them out that keeps
  the model set there.
