# Self-improvement: next steps (planned)

What is left of the S-series: gaps in [the loop as built](../design/automation.md#w6-self-improvement-loop), from the inbox of one user (46 proposals
read 2026-12-12, 82 on 2026-12-27). Every idea is built or was replayed and dropped (S13); what each still has to show
is below.

On 2026-12-27 most of what the loop learned from was tool trouble, and most of what it produced was one kind of change:
187 of 218 evidence items were failed calls, big outputs or refetched outputs (3 were corrections or interrupts), and 64
of 82 proposals were CLAUDE.md lines, with no skill edit or allow rule and one workflow. S15 is about
better evidence, S12 to S14 about better changes. Retros have room to cost more: the 17 in the ledger came to $2.95,
against $3,967 for turns.

What has happened with all of this so far is in the [2026-12-29 figures](../findings/self-improvement-2026-12-29.md).

S2 and S3 (measuring the targeted failure, retiring rules) are built; open for them: tune the retirement thresholds.
Since verdicts need a gap too wide for chance ([figures](../findings/verdict-chance-2026-12-30.md)), 16 changes have
one (2 helped, 14 flat); 8 of 8 removals were accepted.
S11 (a trial period for a rule) is [built](../design/automation.md#w6-self-improvement-loop); open for it: 5 rules with
a verdict from both groups, and how often a failure is too rare for one.
S1 (tasks for ccx) is [built](../design/automation.md#w6-self-improvement-loop); open for it: whether real retros file
good ones (none has yet), and whether tasks get started rather than pile up.
S8 (a check of ccx's own records) is [built](../findings/self-audit-2026-12-27.md) and has filed 3 tasks in
the app, each fixed since. Open for its [measurements](../findings/health-records-2027-01-02.md): no task has come from
them on real work yet, and their budgets are untuned. Not recorded: a crash that is not a panic, freezes in layout or
paint except just after a session is closed, and what you do after ccx gets something wrong (interrupts, rewinds,
denials). A task whose fault is no longer seen now says so; open for it: whether later weeks' tasks
are as good. Not built, from the [2026-12-30 audit](../findings/self-audit-2026-12-30.md): it cannot see work left in a
copy for longer than its 7 days of log, and its saver tally reads every session of 30 days whole (41 to 48 s).

S9 (learning from escaped bugs) is [built](../design/automation.md#w6-self-improvement-loop); open for it: a proposal
from a real retro of one gets accepted, what such a retro costs, turning a case into a
[benchmark](../design/benchmark.md) task, and whether to run it without a click.
S10 (learning from your answers) is [built](../design/automation.md#w6-self-improvement-loop); open for it: a
preference line from a real retro gets accepted, and fewer questions follow with no more corrections (questions are 19
of 120 recorded turn hours, time away included).

S12 (merging rules that say the same thing) is [built](../design/automation.md#w6-self-improvement-loop); open for it:
a real retro proposes a merge that gets accepted, CLAUDE.md gets shorter and the failures behind the merged lines do
not return. Its second half, a size note from ccx when a big file is read, is not built: a hook can only add text beside
the result, after the whole file is already in context. The one form that acts before is a refusal, and 80 % of big
whole reads were used ([figures](../findings/big-reads-2026-12-10.md)). Three lines in this repository's CLAUDE.md that
only list such files are still there.

S13 (a learned file map) is not built: replayed, the files named from earlier sessions are barely better than the most
edited ones, and 15 % of them get edited ([finding](../findings/file-map-2026-12-28.md)).

S14 (savers must earn their place) is [built](../design/automation.md#w6-self-improvement-loop) for the three that can
be judged from sessions; open for it: one is changed or removed because the check filed it (none
[qualified](../findings/earned-2026-12-28.md); the bulk-output refusal of `cat` was dropped on a
[separate count](../findings/bulk-output-cat-2027-01-02.md), and whether the note in its place leads to narrower reads
is not measured).

S15 (a retro per failure) is [built](../design/automation.md#w6-self-improvement-loop); open for it: whether more of its
proposals are accepted than of session retros (the view counts both; none has run on a real model yet).

S4 (checks for a rule that is ignored) is [built](../design/automation.md#w6-self-improvement-loop), and one check from
a real retro has stopped a repeat; open for it: more of them (8 are offered and not taken), and whether one refusal a
session is enough.

S5 (work for accepted notes) is [built](../design/automation.md#w6-self-improvement-loop) as **Start a session** and
**Done**; open for it: **Add to backlog**, once the [backlog runner](backlog.md) has a board to add to (M12.1).

S6 (promoting what several projects learn) is [built](../design/automation.md#w6-self-improvement-loop); open for it:
a line actually offered and taken, and whether a third project then avoids the failure.

S7 (mining successful routines) is [built](../design/automation.md#w6-self-improvement-loop); open for it: a retro
proposes a single command for one, it is accepted, and the calls of those sessions go down. The measure counts sessions
that still go through the routine, not turns ([figures](../findings/routines-2026-12-28.md)).

Work left out of a commit and the figures by model are [built](../design/automation.md#w6-self-improvement-loop)
(steps 21 and 22); open for them: a real flag that a retro turns into a rule, whether flags fall afterwards, and
whether the figures by model move by more than the work does (the [outcome benchmark](context-and-quality.md)'s fixed
tasks, run per model, would answer that; it needs your OK to spend turns). The [retro model](../design/automation.md#w6-self-improvement-loop)
can be a better one than Sonnet; open: whether its proposals are accepted more often, and what such a retro costs.

Unmeasured, from the [2026-12-25 audit](../findings/retro-audit-2026-12-25.md):

- What a retro costs without MCP schemas, over 5 retros: after 4, 20k to 23k `cache_write` tokens and $0.09 to $0.11,
  against 47k to 58k and about $0.22 before.
- Whether the cleaned evidence gets more proposals accepted, and whether the suggestion thresholds still fit now that
  searches that found nothing are not failures (they were checked with those counted).
- A real `codex exec` retro with the Codex config's MCP servers turned off (checked only with `codex mcp list`).
