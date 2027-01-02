# Automation and shell (W1 to W6)

Open items are in [../roadmap/features.md](../roadmap/features.md#automation).

## W1. Message queue

`chat/outbox.rs`. Enter while a turn runs queues the message, with its attachments. Rows can be cancelled (the message
goes back into the message box), moved up, dragged to another place, or sent now (interrupts first). Alt+Up and Alt+Down in the message
box move the selected row (the newest one if none is selected). Background sessions drain their own queues, and a session with an unpaused queue
counts as busy.

The next item is sent only after a successful result. The queue **pauses** on an error, a dead process, a usage limit
(including a turn that only [wrapped up past one](sessions.md)),
a pending permission, a user stop or a spawn failure; Resume continues it. Restored queues start paused.

## W2. Drafts

`ccx_history::Drafts`, `drafts.json`. Each session keeps its own draft, including unsent new sessions (several in
one folder stay separate); switching or quitting never loses typed text. Pasted images are not written to disk. Saved
sessions with a draft show a pencil, a "Drafts (n)" link above the list shows only those sessions, and
Up on an empty message box walks back through sent prompts.

## W3. Tray and window

`ccx-tray` (Win32, no extra crates), `chat/shell.rs`.

- Close hides to the tray by default; minimise-to-tray is optional. Ctrl+Q and tray Quit quit.
- The tooltip carries status ("1 needs you, 2 working") and the menu lists waiting sessions.
- The icon carries a dot for the state: orange while a session waits for you (with `loud_alerts`), grey while a queue is
  paused, blue while a turn runs, none when idle. The menu offers "Pause all queues" (holds every queue that has
  messages; a turn in flight is not touched) and "Resume all queues".
- `start_hidden` starts with the window hidden in the tray (only when the tray icon exists).
- Permission requests always notify when the window is hidden or unfocused; "turn finished" is opt-in.
- GPUI draws nothing while a window is hidden or minimised, so the wake-up task pumps sessions itself then.
- **Single instance** (named mutex): a second launch forwards its arguments and exits; `--cwd` opens a session there.
  Relaunches wait for the old process. Mock runs are exempt; `--new-instance` opts out.

## W4. Processes

ccx's `claude.exe` processes are already direct children of `ccx.exe`. Separate `claude.exe` entries in Task Manager
belong to the official desktop app. The exe's version info says "ccx", and a Processes card shows per-session pid,
process count and private bytes, plus a first "ccx" row for ccx.exe and its non-session helper processes.

## W5. Workflows

`ccx-workflow` (pure, tested) and `chat/workflows.rs`. A workflow is a TOML file in `%APPDATA%\ccx\workflows\` or
`<repo>\.ccx\workflows\`:

```toml
name = "fix-failing-tests"
env = "."                       # project files only
model = "sonnet"
permission_mode = "default"     # bypassPermissions and dontAsk are refused
allowed_tools = ["Read", "Grep", "Edit", "Bash(cargo test:*)"]
trigger = { manual = true }     # or { schedule = "0 9 * * 1-5" }, { on = "session_end" }, "turn_end", "git_commit"
budget = { max_turns = 8, max_minutes = 30, stop_if_5h_usage_over = 80 }

[[step]]
prompt = "Run `cargo test --workspace`. If anything fails, fix it."
check = "cargo test --workspace"   # exit 0 = done, otherwise the output goes back to Claude
max_iterations = 3
on_fail = "Write what is still failing to .ccx/last-failure.md."

[[step]]
prompt = "Summarise what you changed in five bullets."
```

- **A run is a normal, parked live session.** `allowed_tools` is the only pre-approval; permissions stay interactive.
- With `worktree = true`, `check` runs in the worktree the session reports (`init.cwd`), in the matching subfolder when
  `env` is one, and never falls back to the main folder. A `check_first` check on the first step comes before any
  session, so it looks at the folder the worktree will be made from.
- Pause rules match the queue. The budget guard runs before every send. Accounts are never switched.
- `check` runs hidden in a Job Object with a timeout; the last 200 lines are kept.
- Schedules fire only while ccx runs (`catch_up = true` runs one missed slot on launch).
- Without `worktree = true`, a run refuses to start while another session in the folder is busy or waiting.
- Prompts expand `{{project}}`, `{{past_runs}}` and `{{check_output}}`.
- Records go to `%APPDATA%\ccx\runs\`, with turns and cost.
- **`git_commit`** fires when the commit a workflow's folder is at changes. ccx reads `HEAD` from `.git` (no process;
  plain repos, linked worktrees and packed refs) after each turn ends and after a commit made from ccx, so it sees
  commits Claude made. The first look at a folder only records a baseline, and a workflow run's own commits are
  absorbed so it cannot start itself.
- **`check_first = true`** on a step runs its check before any turn: a passing check finishes the step without
  spending one, a failing one sends the prompt with `{{check_output}}` filled in, then the usual fix rounds follow.
- **Built-in check `builtin:rebuild-ccx`** builds ccx from its source the way `--hot` does (no shell command). The
  **`rebuild-and-fix`** template (offered only in ccx's own checkout) is `--hot`'s loop as a workflow: build first,
  ask Claude to fix the errors only when it fails (up to 3 rounds), and after a passing build restart into the new
  build through the same hand-over `--hot` uses.
- **Built-in templates** follow the project type (Cargo, npm, Go, Python, .NET): `fix-build`, `test-until-green`,
  `fix-lint`, plus `review-diff` and `claude-md-audit` (read-only) anywhere.

## W6. Self-improvement loop

Evidence from sessions becomes small, reviewable changes. **Nothing is applied without approval.**

1. **Signals** (`signals`, local, no tokens): corrections, interrupts, denials, failed and repeated calls, repeated
   instructions across sessions. Oversized outputs and repeated reads count as waste, not friction.
   Claude reporting that another session got in the way (its edits, build or commit) is its own signal, in neither. Output a filter held back that a later
   call had to fetch (`recovery`: an unfiltered re-run, a saved full output opened, a refused read done anyway) counts
   as waste. Calls auto mode gave no verdict on because a hook rewrote them after review are skipped: ccx handles
   those, not the user. Other failures from the user's own setup (hooks, permission rules) still count.
   Also skipped: a script whose last command is a search that found nothing (exit code 1), the CLI's compaction summary
   (saved as a user message; it also resets what counts as a repeated read) and messages ccx sends for the person. A
   failure's excerpt keeps the text around its error message, or the start and the end.
2. **Retro** (`retro`): one capped `claude -p` run on `retro_model` (Sonnet unless another is picked in the view,
   "Retro model": a better model than the one that did the work finds better changes; capped at $0.25 for Sonnet or
   Haiku, $1.00 for larger ones) with no tools, no MCP servers (`--strict-mcp-config`:
   `--tools ""` leaves their schemas in the request, [findings](../findings/retro-audit-2026-12-25.md)) and no saved
   session, answering a JSON schema (`fixtures/claude/retro_json_schema.json`). A proposal that cites no evidence is
   dropped. Its prompt carries rules learned from the owner's 7 rejections
   (2026-12-11; 4 were guard clashes with other sessions, 1 a one-off port workflow, 1 a duplicate): no CLAUDE.md line for
   a refusal by ccx's own guard or a quirk of a general tool such as rtk (a `note` naming it instead), nothing standing for a bounded effort, and no
   rewording of a rule CLAUDE.md already has (also checked in code: such a CLAUDE.md line is dropped before filing). A
   CLAUDE.md over 16,000 characters is shown as its start plus its last 6,000 (retro lines are appended at the end), and
   earlier decisions are listed as one line each, the newest 40, without accepted lines that stand in the CLAUDE.md
   shown. `cargo run -p ccx-workflow --example retro_prompt -- <session.jsonl> [--full]` prints what a retro would be
   given, at no cost. It may propose fixes to the user's own setup, but never a
   hook change or one-call-per-response batching to dodge auto mode's no-verdict failures. A session with enough friction suggests one, until a retro has run on it (recorded in `improvements.json`): after that it is never suggested again and gets no automatic one, though the session menu can still run one. Clicking the "Retro suggested" chip asks "Run a retro?" first (Run or Cancel). A session that ends a turn in the background with that much friction is also marked in the sidebar (a "Done, retro suggested" line, or a ↻ glyph on its saved row) until it is opened or its retro runs. Run it from the session menu, or automatically per folder
   (`auto_retro`, off by default, only when the signals justify it, at most hourly).
   A retro reviews one session but also sees the folder's newest 20 (worktrees included): sentences typed in 3 or more
   of them and friction that recurs in 3 or more (the same error message, or without one the same program and script;
   a denied program; huge outputs of one program or file, not counting a `cat` that wrote a file or an `echo` label; clashes with other sessions) are added to its evidence as "recurring in N recent sessions" and proposals are told to prefer
   them. These cost no extra tokens beyond the few evidence lines. Not yet measured: whether proposals made from
   recurring evidence get accepted more often than one-off ones.
   It is also given what the user chose when Claude asked (`answers`; built 2026-12-27): up to 12 answered questions
   from the folder's newest 100 sessions, once 3 of them asked anything, choices against the recommended option first.
   Only when 3 answers to different questions show the same choice may it propose a CLAUDE.md line stating the
   preference. Questions are rarely worded the same twice ([figures](../findings/answers-2026-12-27.md)), so the
   matching is the retro's, not code. About 800 tokens more in a retro that has them.
   A git worktree counts as its project throughout: proposals are filed under (and applied to) the main checkout, and
   the Improvements card, trend, friction before and after and `auto_retro` include its worktrees' sessions, also
   after a `.claude/worktrees` folder is removed.
3. **Inbox** (`improvements.json`): kinds are CLAUDE.md line, permission allow rule, note, workflow file, skill edit, and
   removal of a CLAUDE.md line (step 5, filed by ccx, never by a retro). Each
   shows its evidence with Accept, Edit, Reject (with a reason fed to later retros) and Revert. Accepted and rejected proposals expand to show why they were made and their evidence (older rejected ones are counted, not listed). Targets are backed up
   first. A CLAUDE.md line can be tried before it is added (step 13). **Committed** (`commit_retro_changes`, on): a CLAUDE.md or skill change that Accept or Revert makes to a
   tracked file is committed at once, that file alone, as `docs(retro): …`, on the branch the checkout is on. Left
   uncommitted it read as another session's edit to every session in the folder, and a separate copy, made from the
   last commit, did not have the rule ([figures](../findings/measurements.md#the-guard-after-17-days-2026-12-25)). A
   file that already had uncommitted changes is written and left uncommitted, and the message says so. Nothing is
   committed for an untracked or ignored file, a detached `HEAD`, allow rules or workflow files. Hooks run; a refused
   commit is reported and the change stays in the file.
4. **Measure** (`targets`, no tokens): an accepted change is judged by the failure it targets. Each evidence item has a
   signature (a failed call's error message, else the program that failed; the program of a denied call or huge output;
   the file type of a huge Read), and the row says "hit in 10 of 20 sessions before, 1 of 20 after", over up to 30
   sessions on each side of the accept time, without the session the proposal came from. A preference taken from
   answers targets the question's label: a session hits it when it asks one with that label again. Corrections,
   interrupts and clashes with other sessions have no signature; a change built only on those shows friction per session as before. A
   verdict needs 3 sessions before, 5 after and the failure seen before: **helped** at half the rate or less, **worse**
   at 20 points higher. Either takes a gap that chance alone would give at most 1 time in 10 (Fisher's exact test, one
   side, [figures](../findings/verdict-chance-2026-12-30.md)); a smaller one gets no verdict, and no friction figure
   stands in for it. Signatures lean broad, since one that matched too little would make a working rule look unused.
   Broad counts alone can show **helped** but not **worse**: "any `python` failure" or "any big `.rs` read" rises with
   the work done, so **worse** takes a rise of the very same failure (its own message, or a denied call). The row says
   when a rise has none of it.
   Figures on real sessions are in [findings](../findings/targeted-failures-2026-12-12.md).
5. **Retiring rules** (`retire_proposals`, on): when the view loads, an accepted CLAUDE.md line that is still in its
   file gets a **Remove line** proposal if its failure still recurs (at least 3 hits each side, at three quarters of the
   old rate or more, 10+ sessions since; only the same message or the same denied call counts here, not any failure of
   that program, [findings](../findings/retro-audit-2026-12-26.md)), or looks like a one-off (not seen in 10+ sessions before or 30 since; never for
   a rule that came from a denied call, or whose evidence includes something no signature can follow: a clash, something
   typed, a command that only printed output). A rule whose failure stopped is kept. Accept removes exactly that line, with a
   backup; Revert puts it back. Rejecting it is final. Both thresholds are untuned guesses.
6. **Skill edits** (`skills`, `skill_eval`): the retro sees the project's own skills (`.claude/skills/*/SKILL.md`, up
   to 16,000 characters in all) and may propose a complete new SKILL.md for one of them, with a short read-only task
   that shows whether it is better. Only an existing project skill can be edited (never a new or user-level one),
   and the text must keep the front matter (same `name`, a `description`) and stay under 12,000 characters. Accept
   writes it with a backup; Revert restores the backup, unless the file was edited by hand since. **Evaluate** (two
   clicks, up to $0.90) makes two throwaway git worktrees of the project at `HEAD`, one with the current skill and one
   with the proposal, runs the task in each (`--tools Read,Grep,Glob,Skill`, no MCP servers, no saved session, $0.30 cap each), then a
   tool-less judge run picks the better answer without being told which is new (the order alternates). The result
   (better, same, worse, and each side's turns and cost) shows on the proposal; it informs the reviewer and never
   accepts anything. The worktrees are removed afterwards.
7. **Weekly spend cap** (`retro_weekly_cap_usd`, default $2, 0 = off): retros (manual and automatic) and skill
   evaluations add what the CLI reported to `%APPDATA%\ccx\retro_spend.json`, failed runs included. A run whose worst case (its
   `--max-budget-usd`, three times that for an evaluation) would pass the cap in the last 7 days does not start. The
   cap and the week's spend show in the Self-improvement view.
8. **Account** (`retro_account`, default the active one): retros and evaluations can run on another stored account
   through `cswap run <n> --require-session --share-history --`, the same launch a pinned session uses, so the spend
   comes off that account's limits. Chosen under "Run on account" in the Self-improvement view.
9. **Agent** (`retro_agent`, `workflow_agent`, default Claude; built 2026-12-18). "Run retros with" in the
   Self-improvement view picks `claude -p` or `codex exec` (read-only, ephemeral, strict output schema, ChatGPT login,
   with the MCP servers of the user's Codex config turned off by name for the run, since it uses no tools;
   [findings](../findings/codex-exec-retro-2026-12-18.md)). A Codex retro has no weekly cap check, no cost figure and
   no account pin, and `retro_codex_model` names the model when Codex's default is rejected by the plan. "Run retro"
   on a ChatGPT session reads the thread through `thread/read` and the prompt says "Codex session" and forbids
   permission rules. Workflows: "Run workflows with" on the Workflows card sets the agent of a workflow's job session,
   and a workflow file may set `agent = "claude" | "codex"` to override it; a Codex job ignores the file's `model` and
   `allowed_tools`. A Codex-thread retro files its proposals under the thread's own folder (looked up with
   `thread/list`), else the folder on screen. Checked live 2026-12-18 (`real_codex_workflow_then_retro_of_its_thread`,
   two turns on the ChatGPT login): a one-step workflow with a check ran to Completed on Codex in one turn, its
   thread read back through `thread/read`, and a retro of it through `codex exec` added a proposal. In a ccx window
   (2026-12-21, [findings](../findings/m15-chatgpt-2026-12-21.md#h-a-workflow-and-a-retro-from-the-apps-own-buttons)): **Run** on a
   ChatGPT workflow that needs an approval, and "Run retro" on a ChatGPT row. ChatGPT reports no cost, so its runs show none.

9. **Self-audit** (`audit`, no tokens; "Audit of the loop itself" panel and an "Audit warnings" tile in the view): the
   loop checks its own record against the files and history, per folder, whenever the view opens or a proposal is
   decided. It reports as warnings: an accepted change after which friction per session rose by 0.5 or more
   (suggesting Revert), a workflow file that is gone or a removed line that is back (Revert tidies the record), an
   accepted or pending allow rule, workflow or skill that today's guardrails would
   refuse, a skill edit accepted though its evaluation said worse, the same proposal filed twice, half or more of the
   accepted changes reverted, and retros that cost money with nothing accepted. As notes: changes with no measurable
   effect after two weeks, proposals pending 14+ days, a kind of proposal that is always rejected, spend per accepted
   change, and in one note the CLAUDE.md lines, allow rules and skill texts rewritten or removed by hand, which Revert
   would refuse. Findings are advice; the audit never changes a file or the inbox. The before/after figure is the same
   rule as the inbox rows (3 sessions minimum; 0.5 friction per session is the smallest difference counted), except that a verdict from step 4
   takes its place. These
   thresholds are untuned guesses, not measured. The retro suggestion thresholds were checked against 200 real sessions
   and the inbox's outcomes ([findings](../findings/retro-thresholds-2026-12-09.md)): 4 clashes with other sessions
   (was 3) now suggest one; the rest stayed. Failed calls, huge outputs, repeated reads, clashes and refetched filtered
   outputs must also come at 1 per 20 tool calls or more, so a session of hundreds of calls (long Opus runs) is not
   flagged by length alone ([findings](../findings/retro-long-sessions-2026-12-21.md)); corrections, interrupts,
   denials and repeated failures stay plain counts.

10. **Tasks for ccx** (`ccx_tasks`, `chat/ccx_tasks_view.rs`; built 2026-12-27). What ccx itself should handle goes to
    `%APPDATA%\ccx\ccx_tasks.json`, not to a project's CLAUDE.md: 7 of 13 rejections said so in words. Two ways in: a
    retro may answer with kind `ccx_feature` (its prompt lists the tasks already filed), and **ccx should do this**
    rejects a proposal and files it with its evidence. That button shows while a proposal is being rejected (what is
    typed becomes the reason) and on opened rejected ones. The "Tasks for ccx" panel in the view shows them whatever
    folder is open, and the Improvements card counts them. **Start a session** opens a new session in ccx's source folder
    with the task in the message box; ccx never sends it, and the quotes in it are marked as data. **Done** lets the same
    thing be filed again if it comes back, **Dismiss** does not. A task that says the same as an open or dismissed one is
    not filed. All of it is there only when ccx's source is on the machine (next to the installed exe, or the checkout it
    was built from); without it, a retro is not asked for the kind. Tasks have their own file because they belong to no
    project, and because an older ccx sets an inbox with an unknown kind aside and starts empty. Not measured yet: whether
    real retros use the kind well.
11. **Check of ccx's own records** (`self_audit`, on; no tokens; built 2026-12-27, measurements 2027-01-02). A retro
    reads one session's tool calls, so it cannot see ccx failing. While ccx runs, every 6 hours, the last 7 days of
    `ccx.log` and `guard\log.jsonl` are compared with the 7 before, off the UI thread; the read of saved sessions
    (step 15) stays weekly. It names no particular fault; it reports a warning that is new or 3 times as frequent (3 or
    more a week; one new error is enough) or simply frequent (10 or more a week), 3 or more separate copies whose
    last merge attempt failed (a copy is told by its folder, so a merge that worked after a restart
    clears it), a guard that refuses 3 times as large a share of its calls (10 or more), and a guard whose
    slowest twentieth takes 100 ms or more and twice what it did. Trouble of the service, the account or the network, and
    turns the user stopped, are left out, and without a day of the earlier week on record nothing is called new. Each
    finding becomes a task (step 10) with up to 3 log lines: an open one gets the new figures, a dismissed one stays
    dismissed, and a done one is filed again only if it happened often enough since. An open one also says when its fault
    was not seen for a week or more: "it may be fixed" (nothing is closed for you). A warning or a merge left out is seen
    when logged; a refusing guard while it still refused 10 times within 7 days; a slow one while its slowest twentieth
    still takes 100 ms or more; a saver (step 15) while a firing of it was undone. **Check now** in the panel runs it at
    once; `cargo run -p ccx-workflow --example self_audit` prints the findings and files nothing. On past records it finds
    both faults of the 2026-12-26 hand audit ([findings](../findings/self-audit-2026-12-27.md)). Not run with the mock.

    **What ccx measures about itself** (`ccx_log::health`, rules in `ccx_workflow::health`). The log says little about
    how the app behaves, so rare events are also written to `logs\health.jsonl` (rotated at 512 KB), local only, and not
    under `--mock`, in tests or by hook processes; `self_audit` off stops both the records and the check. Unlike the log
    rules these are budgets, so a fault that was always there is found too. Each panic's place is its own task.

    | Recorded | Filed when, within 7 days |
    |---|---|
    | A step of the UI thread that took 250 ms or more, or a freeze between steps seen by the watcher after a session is closed (`layout or paint`) | the same step 5 times |
    | A `claude` or `codex` process ended before any message reached it, with how long it lived | 10 or more within a minute, each alive under 10 s (a restart loop) |
    | A message kind ccx does not read and `ccx_proto` does not list as ignored (once a run per kind) | once |
    | An error shown in a toast or the conversation (account, service and network trouble left out) | the same one 3 times |
    | Time from process start to the first frame, restarts after a rebuild left out | median over 1 s, 5 or more starts |

    The figures are guesses ([why these](../findings/health-records-2027-01-02.md)).
12. **Escaped bugs** (`escaped`, `chat/escaped_view.rs`; built 2026-12-27). Friction signals say nothing about work that
    went smoothly and was wrong. When the view opens on a git repository, each `fix` commit of the last six weeks is
    traced, off the UI thread and with no tokens, to the commit that wrote most of the lines it removed: `git blame -w
    -M -C`, so moved code counts for who wrote it, ignoring braces, comments, imports and text or lock files. A fix
    that only adds lines cannot be traced. The view shows the share of each week's changes corrected within 3 days (the
    trend; only changes that have had their 3 days are counted, and `docs`, `chore`, `test`, `ci`, `build`, `style` and
    `revert` commits are not changes), and the newest such fixes. **What would have caught it?** on one of them (two
    clicks) runs a retro (step 2's runner, cap, account and weekly budget) given what the session was asked, the change,
    the build and test commands it ran before committing, and the fix. The session is the one whose `git commit` printed
    the hash or, for a quiet commit, holds the subject in its command; without one the retro gets the change and the fix
    only. Its proposals say which fix they came from, are filed under no session (the writing session can still get a
    retro of its own), and are never offered for removal, since no signature can follow them: the trend is their
    measure. `cargo run -p ccx-workflow --example escaped -- <repo> [fix]` prints the trace or one case's prompt at no
    cost. Figures from this repository are in [findings](../findings/escaped-bugs-2026-12-27.md).

13. **Trial before a rule is written** (`trial`; built 2026-12-28). **Try it first** on a pending CLAUDE.md line gives it
    to every other new Claude session of the project through ccx's prompt addition; CLAUDE.md is not changed. A new
    session is put in the smaller group of each running trial (a random one when they are level, so two trials do not
    split the sessions alike), and its group is written to `%APPDATA%\ccx\trials.jsonl` once it has an id. A resumed
    session keeps its group. Sessions already running, older ones resumed, and sessions run outside ccx are in neither
    group and never get the line. A line on trial is not counted as waiting for review: the Improvements card says
    "1 on trial" and the Self-improvement view lists it under **On trial**, with a tile of its own. The proposal shows
    the failure it targets (step 4's signatures) in both groups,
    "hit in 1 of 6 sessions with it, 4 of 7 without", with a verdict once each group has 5 sessions and one of them hit
    it 3 times: **helps** at half the rate or less, **fails more** at 20 points higher, each only when the gap is too wide
    for chance (step 4's test). A rarer failure or a narrower gap gets none, and the trial goes on until you decide. The
    line joins CLAUDE.md only by **Add to CLAUDE.md**, whatever the figures say; **Stop trial** and **Reject** end it,
    and its text cannot be edited meanwhile. After a trial, step 4's "before" ends where the trial began. Not offered for
    a line built only on corrections, interrupts or clashes (nothing to count), nor for one from an escaped bug.
    ChatGPT sessions take no part: Codex does not read CLAUDE.md. The thresholds are untuned guesses.
14. **Merging rules** (`merge`; built 2026-12-28). Once CLAUDE.md has 3 or more one-line bullets under `## Learned from
    retros`, a retro's prompt says it may replace those that say the same thing with one line (kind `claude_md` with
    `replaces`; no evidence needed). Code holds it against the file: each replaced line must be one of those bullets,
    copied exactly, at least two of them, and the new line shorter than them together, so the owner's own lines are never
    touched. The proposal lists what it replaces and any name in backticks the new line lost. **Merge the lines** writes
    the new line where the first old one stood (backup and commit as in step 3), takes the replaced proposals out of use,
    and Revert puts their lines back. The merged line carries their evidence, so step 4 shows whether the failures come
    back; it is never offered for removal (step 5), since "no fewer than before" is what a good merge looks like, and
    cannot be tried (step 13). The same set of lines is never filed twice; a different set can be. Costs about 140 more
    prompt tokens in a retro of such a project. Not measured yet: whether real retros propose good merges.
15. **Savers must pay** (`earned`; built 2026-12-28; no tokens). With step 11, the sessions written in the last 30 days
    are read for what each saver did: the bulk-output refusal, read-dedup and ccx's output filter. A firing is undone
    when a later call fetched what was held back: the refused command run again, or as many characters fetched from its
    files within 6 calls; a refused file read within 3; a saved full output opened. A command refused again in other
    words counts as the same firing with one more step to pay for. One that fired 10 times or more and
    was undone 40 % of the time or more becomes a task for ccx with its figures. So does the bulk-output refusal when its
    extra steps cost more than it saved: each refusal is priced as one more request the size of the one that made the
    call, the saving as the held-back text never written to the cache nor re-read by the session's later requests, both
    in input tokens (a cache write 1.25, a read 0.1, output 5) at 4 characters a token; its removal or change is then a
    developer's call. Commit and lock guards are not judged: a clash that was prevented leaves nothing to count. A filter
    bypass typed up front (`CCX_RAW=1`, `rtk proxy`) cannot be told from rtk's and is not counted. The example
    `self_audit` prints the three tallies ([first figures](../findings/earned-2026-12-28.md)).

16. **A retro per failure** (`failures`, `chat/failures_view.rs`; built 2026-12-28). One session holds one or two
    examples of a failure, too few to act on. When the view opens, the folder's newest 40 sessions are read (no tokens)
    and their failed, denied, huge, repeated and refetched calls are grouped by the key that already finds friction that
    recurs (step 2); corrections, interrupts and clashes are left to session retros. A shell message any command prints
    ("no such file or directory", "is a directory") is one failure per program that said it: `grep` with a guessed path
    is not `python` run from the wrong folder, and as one group a proposal about either hid the other. A failure met in 3 or more of them,
    with no proposal about it waiting or in use and no retro of its own yet, is listed under **Keeps coming back**.
    **Review all examples** (two clicks) runs one retro (step 2's runner, cap, account and budget) given up to 12
    examples, one per session first, with how many sessions it hit. It may propose a CLAUDE.md line, an allow rule, a
    note or a task for ccx. A rejected proposal does not stop it, since "not enough evidence" is what it is for. Its
    proposals are measured, tried and retired like any other (steps 4, 5 and 13), session retros stop being given that
    failure, and the panel says how many of each kind of retro's proposals were accepted. With `auto_retro` on, a
    session that ends without 2 corrections or interrupts of its own, and that hit such a failure, gets the failure's
    retro instead of its own, at most one retro an hour as before. `cargo run -p ccx-workflow --example failures --
    <folder> [number]` prints the list or one prompt. [Figures](../findings/failures-2026-12-28.md).

17. **Checks** (`checks`, `rule_check.rs`; built 2026-12-28). A rule that was written down and still broken can be
    enforced instead of repeated. A check is a tool (Bash, PowerShell, Read, Edit, Write or Grep) and a regular
    expression over the command or file path; it is data, never a command. A retro may propose one (kind `check`), and a
    CLAUDE.md line in use that 3 or more sessions since have still broken is offered under **Keeps coming back** as
    **Make it a check**, a failure retro (step 16) told which rule is ignored. Code refuses to file a pattern that is
    broken, matches the empty string or ordinary calls, has fewer than 3 literal characters, or matches none of the
    calls it cites. A `Read` check whose cited reads were all huge outputs covers reads of a whole file only: one given
    `offset`, `limit` or `pages` is what such a rule asks for (a path pattern alone would refuse it). The card shows how
    many of the calls in recent sessions it would have matched and how many of those failed, and **Refuses once** can be switched to **Warns only**. It is kept as a note that holds the check, so an
    older ccx still reads the inbox. **Turn on** puts it in force for Claude sessions started afterwards in the project:
    a `PreToolUse` hook, added only where a check is in use (`ccx hook rule-check`; for shell calls a part of
    [`ccx hook shell`](sessions.md#hooks-around-a-shell-call)), refuses the first matching call
    of a session with the rule's text and lets later ones run; `CCX_NO_CHECKS=1` bypasses it. **Revert** switches it
    off, in running sessions too. Refusals, calls run anyway and warnings are kept in `checks.jsonl` and shown on the
    row; a check refused 5 times or more and run past half of them is an audit warning (step 9). A refusal is not
    counted as a failed call. Not measured yet: whether real retros propose good patterns.

18. **Accepted notes get work** (built 2026-12-28). A note changes no file, so an accepted one stays marked "nothing
    done yet" in **In use** until **Done**. **Start a session** (also **Start a session for this** on a pending one,
    which accepts it) opens a new session in the note's folder with the note, its reason and its quotes (marked as data)
    in the message box; ccx never sends it. One left 14 days is an audit note (step 9).

19. **What several projects learn** (`promote`; built 2026-12-28; no tokens). Once CLAUDE.md lines that wait or are in
    use in 2 or more projects target the same failure (step 4's signatures, leaving out a bare program failure and shell
    messages any command prints), the view offers one of them under **Learnt in several projects**: the one in use, else
    the newest. **Use everywhere** stores it in `learned_lines` in settings.json, listed and removable in Settings, and
    ccx adds those lines to every new Claude session's prompt, leaving out any the project's CLAUDE.md already says; no
    CLAUDE.md is written, the global one least of all. At most 10 lines of 600 characters. Either answer stops the offer
    for those failures. The setting is gated like `system_prompt`, so a session cannot add lines to it. Not measured
    yet: whether a line written for one project helps in another.

20. **Routines that work** (`routines`; built 2026-12-28; no tokens). The other signals only see trouble. A retro is
    also given up to 2 runs of 3 to 6 shell calls that succeeded one after another in 3 or more of the folder's newest
    100 sessions: calls that only look are passed over, and a failure, an inline script, any other tool or a message
    ends a run. It may propose one `claude_md` line with the single command to run instead, or a workflow, when nothing
    is decided between the steps. A routine something was already proposed for is not offered again. A change made for
    one is measured (step 4) by the sessions that still make those calls one by one, and can be retired if they do.
    `cargo run -p ccx-workflow --example routines -- <folder>` prints them. [Figures](../findings/routines-2026-12-28.md).

21. **Work left out** (built 2026-12-29). The [commit check](agent-tools.md#the-commit-check) is the loop's signal for
    work that went smoothly and was not done. A gap it sent back that a commit then filled is evidence, with what was
    asked. Two of them (or one and one correction or interrupt) suggest a retro, whose prompt says to prefer what would
    have had it done the first time. It has no signature, so step 4 cannot count it: an accepted change made for it
    shows the check's flags before and since on its row, and its rules are not offered for removal as one-offs.

22. **By model** (`models`; built 2026-12-29; no tokens). The view reads the folder's newest 80 sessions and shows, for
    each model that wrote them, the sessions, corrections and interrupts per 10 messages, failed calls per 100 calls and
    the commit check's flags. Under 5 sessions it says they are too few to compare. Sessions do different work, so a
    difference is a hint: it is there to see whether a new model, or the lines added for the last one, help.

**Guardrails.** Transcripts may contain injected text, so proposals are data and are never executed. Broad or
destructive allow rules are dropped whatever the model says; proposed workflows are manual-trigger only with narrow
tools and a single known check program. Credentials, accounts, hooks, `deny` rules and the global CLAUDE.md are never
targets. A skill edit can only replace an existing skill file of the project, whole and validated; the evaluation's
runs are read-only and happen in worktrees, never in the project folder.
