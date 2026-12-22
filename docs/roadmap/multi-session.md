# Session messaging and shared checkouts (steps 0 to 3, 6, 7a and 9 built, 4 in part; 5, 7b and 8 planned)

**Gain:** fewer turns lost to "another session has …": waiting on a locked build, debugging someone else's half-finished
edit, untangling a commit, or leaving finished work uncommitted. Parallel sessions can also be seen talking to each
other.

## Baseline (2026-12-06)

A regex scan of the transcripts in `~/.claude/projects`, all projects. It is rough: one sentence counts in one category
only, in the order shown.

| What Claude wrote about another session | Sentences | Transcripts |
|---|---|---|
| Commit or staging interference | 464 | 218 |
| Concurrent edits to the same files | 216 | 149 |
| Compile or tests broken by a mid-edit | 155 | 100 |
| Build or test lock, port or server contention | 143 | 96 |

Also 66 edits refused because the file had changed, in 45 transcripts. 398 transcripts mention another session at all.
Most mentions are from one Java project, not from ccx, so nothing below may be specific to Rust or to this repo.

## What exists today

- Step 0 (spike) and step 1 (messaging in ccx) are built: see [design](../design/sessions.md#messages-between-sessions)
  and [findings](../findings/cli-protocol.md#messages-between-sessions-cli-21337-2026-12-07). Not yet checked: whether
  idle exit removes a session from `ListAgents` at once.
- Two sessions in one folder get a warning. Isolation is the worktree toggle, turned on for a new session while the
  folder is busy ([design](../design/sessions.md#separate-copy-for-a-busy-folder)).
- The conflict guard and the build lock (steps 2 and 3 below) are built.
- `.cargo/config.toml` here sets an absolute `target-dir`, so even worktrees of ccx share one build output.

Messaging alone will not remove most of the table above: a session has to know there is a conflict before it can ask
about it. Steps 2 and 3 deal with the conflicts. A tighter scan with weighted tokens and time is in
[measurements](../findings/measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08).

## Steps 2 and 3: built (2026-12-08)

The ledger, the edit warning, the commit guard and the build lock are built; see
[design](../design/sessions.md#conflict-guard). They are hooks with `if` filters, so no process starts for Bash
calls other than `git add`, `git commit` and builds. Still open:

- **Shell edits** are built ([design](../design/sessions.md#conflict-guard)), and the async hooks they rely on are
  checked with a real `claude`
  ([finding](../findings/cli-protocol.md#async-hooks-do-not-hold-up-a-bash-call-cli-21339-2026-12-08)). Not measured:
  how many shell edits are left out as ambiguous, or end in `no_window`, in daily use (`bash_post` outcomes in
  `guard\log.jsonl`).
- **Verify against the real CLI**: the edit warning's `additionalContext`, and a refused commit
  ([verification](verification.md)). The `if` filters and the context after a failed build are checked
  ([finding](../findings/cli-protocol.md#hooks-after-a-failed-bash-call-cli-21339-2026-12-08)).
- **Measure:** after two weeks with both on, run `tools/usage_audit/interference.py` over those weeks and
  `tools/usage_audit/guard_report.py`. Record both next to the
  [baseline](../findings/measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08). Remove
  what does not move the numbers.

## Step 4: isolation that is easy to take

The only real fix for half-finished edits. The [2026-12-13 audit](../findings/usage-audit-2026-12-13.md#other-sessions-work)
found interference unchanged with the guard on (12.2 % of weighted tokens) and worktree sessions flagged less (3.1 %
against 11.0 %, 7 transcripts). Few sessions use the existing worktree option, so ease of use is the thing to build.

- **Built (2026-12-13):** a new session turns the separate copy on while another works in the folder
  ([design](../design/sessions.md#separate-copy-for-a-busy-folder)). Not measured: rerun
  `tools/usage_audit/interference.py` after two weeks and compare with 12.2 %.
- **Built (2026-12-22):** **Merge and remove** in the git panel; conflicts stop and are shown
  ([design](../design/features.md#x2-git-and-worktrees)). Not checked: removal while a real `claude` has just stopped
  (the folder may stay locked for a moment; ccx retries for 5 s), and that a real model answers the next message in the
  main checkout with the conversation intact (the CLI's resume was checked without a model, and the view moves there).
- Give each worktree its own build output where the project pins a shared one (here: set `CARGO_TARGET_DIR`). Record
  the disk and cold-build cost before keeping this.
- Rules that say "commit on the current branch" mean the worktree branch there; check that Claude follows them.

## Step 5: across accounts

Each `cswap run` config dir has its own `sessions/` folder, while `projects/`, `skills/` and `commands/` are linked to
the default one. Sessions on different accounts therefore probably cannot see each other. After
[X8](accounts.md), try linking `sessions/` too (a directory junction): the pipes are local to the machine, so discovery
may be all that is missing. Spike before building, since it edits cswap's folder and cswap may undo it. Steps 2 to 4
work across accounts regardless, because they live in ccx.

## Step 6: commit only my changes (built)

Built 2026-12-08: see [design](../design/sessions.md#commit-only-my-changes). Commit and staging interference was the
largest category since ccx became the daily driver (296 of 594 flagged responses,
[figures](../findings/measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08)). How much of
it this removes is not known. Still open:

- **Run it with a real `claude`:** whether Claude takes up the command when the guard names it, and whether the edit
  hook's `tool_response.originalFile` is present for large files (saved transcripts often drop it; the hooks' own copy
  covers that).
- **A plain `git commit` of a shared file is only warned about, as it runs**, so the advice arrives after the commit.
  Refusing it once, like a commit of another session's files, would reach Claude in time. Decide after seeing
  `commit` and `commit_mine` rows in `guard\log.jsonl`.
- **PowerShell:** the command works there only if its output is piped (`ccx.exe` is a windowed program, which
  PowerShell does not wait for otherwise). Not checked; the guard names the Bash form.
- **Speed:** 1.6 s for one shared file, 3.6 s once 30 of another session's edits are pending
  ([figures](../findings/measurements.md#cost-of-the-guard-and-build-lock-2026-12-08)). Not broken down; fewer git
  process starts per merge is the likely cut, if the wait is felt.
- **Measure:** commit and staging episodes in `interference.py`, before and after. It went in before the two-week
  measurement of steps 2 and 3 was done, so their effects cannot be told apart.
- **Partial commits (2026-12-11):** a file that cannot be split is now left out instead of stopping the commit, and
  shell edits in a shared file are split when the other session's edits are all on record. Before: 16 of about 52
  runs committed nothing (5 named another session's file, 5 shell edits, 4 shared lines, 2 a clean path). Measure:
  `refused` against `partial` rows for `commit_mine` in `guard\log.jsonl`, and whether a `partial` run is followed by
  a second commit of the left-out file or by a message to its session. Checked with a real `claude` (Sonnet): it
  reads the "left out" list and asks before a path commit of the rest, and a shell edit chained with the commit in
  one call is now taken ([finding](../findings/commit-mine-real-claude-2026-12-11.md)). Still open: Opus, and
  whether Claude reaches for `commit-mine` when only the guard's lines name it.

## Step 7: wait for the other session (7a built)

7a (2026-12-08) is built: see [design](../design/sessions.md#waiting-for-another-session). A mock scenario (`wait`)
shows the waiting session surviving idle exit and resuming on the notice. Still open:

- **Run it in ccx with a real `claude`:** two sessions, one blocked by the other's edit. The CLI's side is
  [checked](../findings/cli-protocol.md#idle-subscriptions-cli-21330-to-21339-2026-12-08); ccx's reading of the notice
  is tested against the mock only.
- **How long a subscription lasts** is not known. ccx counts one until its notice, so if the CLI drops one silently the
  process stays until **Stop waiting**.
- **Reply waits** are recognised by the wording of the `SendMessage` result, tested against the recorded text only.
- **A closed session sends no notice**, because ccx kills the process. If waiters are often left this way, ccx could
  tell them itself.
- **Whether Claude takes the advice** to subscribe and end its turn is not checked.
- **Measure:** broken-build episodes in `interference.py`, before and after. 7a went in before the two-week measurement
  of steps 2 and 3, so that one now includes it and their effects cannot be told apart.

**7b, only if 7a falls short:** idle does not mean fixed. A session can end its turn with the files still broken, for
example to ask its user something. ccx would then wait for the ledger instead: send the follow-up once the blocking
files are committed or clean, or say that the other session stopped with them still changed. Two sessions waiting on
each other must be detected and both told.

## Step 8: dev servers and ports (not to be built unless the count changes)

**Gain:** a session reuses a server another one is running, instead of failing on the port or killing it.

**Counted 2026-12-10:** no port or server episode since 2026-12-06
([figures](../findings/measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08)). The design
below stays in case `interference.py` starts reporting them.

**Registry.** Every `claude` process ccx starts is in its own job object, so a listening TCP port belongs to the session
whose job holds the listening process. While a session has background tasks, ccx looks up its listeners (Windows TCP
table, no process spawned) and writes session, port, process id, command and folder to `guard\servers.json`. Entries go
when the process exits. Nothing is parsed from server output.

**What a session is told**, one line, only when it applies:

- Before it starts a server in a checkout where another session already runs one: the owner, port and command, to reuse.
- After a command fails with "address in use" on a registered port: who holds it.
- Before `taskkill`, `Stop-Process` or `kill` aimed at another session's server: refused once, like the commit guard.

**Limits.** Servers started outside ccx, in containers or in WSL are not seen. A reused server stops when its owner's
session closes. It may serve the owner's half-finished edits.

**Spike first:** that servers started by the shell tools stay inside the session's job object, and how to recognise a
server start before its port is open.

**Done when:** a test starts a listener under a mock session and the registry names it, and each of the three lines has a
test. Off with its own setting.

## Step 9: the build lock covers PowerShell (built)

Built 2026-12-08: see [design](../design/sessions.md#build-lock). Builds from the PowerShell tool take the same lock as
Bash ones, are handed back after a long wait, and get the failed-build line; the advice is
`cargo <sub> --target-dir '...' -p <your crate>`, which runs in both shells. Tests cover the splitter, a PowerShell and
a Bash build waiting for each other, release on each ending event, and the advice in both shells. How often builds go
through PowerShell is not counted.

The spike and a live check with a real `claude` are done
([finding](../findings/cli-protocol.md#hooks-on-the-powershell-tool-cli-21339-2026-12-08)): the PowerShell rules
filter, and a PowerShell build waited for another session. They also showed that an interrupted call, and one another
hook refuses, get no Post event, so the app now releases a build's lock when the call's result arrives, and a
session's remaining locks at the end of its turn. Still open:

- **The PowerShell tool's default timeout** was not seen; it is taken to be the Bash tool's. It only sets when a
  holder whose release never came expires.
- **Whether an interrupted Bash call** also gets no Post event (the app's releases cover it either way).
- **Measure:** `lock` rows in `guard\log.jsonl`, which now record the tool (`"tool"`), and `call_end` and `turn_end`
  rows, which count locks left by interrupted or refused builds.
- **Follow-up, not worth building yet:** the commit guard (`git add`, `git commit`) is still Bash only. In transcripts
  from 2026-12-07 to 2026-12-11, 1 of 398 `git add`/`git commit` calls went through PowerShell (and none of 52
  `commit-mine` calls), so a PowerShell guard would cover almost nothing. Recount if that share grows;
  `shell::simple_commands` would serve it.

## Order and measurement

The rest of step 4 (merging, build output) as they are felt. Step 8 only if its count comes to justify it, and 5 with X8. Each step has an off switch and logs its runs to
`guard\log.jsonl`. Steps 2 and 3 are measured as described above (6, 7a and 9 are already in).
