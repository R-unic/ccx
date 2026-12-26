# Self-improvement: next steps (planned)

Gaps in [the loop as built](../design/automation.md#w6-self-improvement-loop), from the inbox of one user (46 proposals,
read 2026-12-12). None is built or measured. In suggested order.
S2 and S3 (measuring the targeted failure, retiring rules) are built; open for them: tune the thresholds once 10+
changes have a verdict, and see how many removals get accepted.

| # | Idea | Evidence | How | Done when |
|---|---|---|---|---|
| S1 | **"This is ccx's job" as an outcome.** A retro may file a `ccx_feature` proposal, and Reject gets a "should be a ccx feature" button. Either one becomes a task in ccx's own [backlog](backlog.md) with the evidence attached | 3 rejections say "should be (a) ccx feature"; the retro can only offer CLAUDE.md lines, rules, notes, workflows and skill edits, so the request ends as free text | A new proposal kind and a task file; offered only when ccx's checkout is known. Text stays data: a person starts the task | A rejected line reaches a task without retyping it |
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
