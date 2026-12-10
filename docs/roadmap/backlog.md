# M12: backlog runner (planned)

A board of tasks that ccx works through while you are away. Each task runs in its own git worktree, must pass a check
command, is merged by ccx when it does, and is then reviewed by you in one batch.

**Gain to prove:** more finished tasks per day, using plan limit that would otherwise go unused. Measured as tasks merged
without you present, the share of them you keep at review, and tokens per kept task against doing the same task by hand
in a session.

## A task

| Field | Meaning | Default |
|---|---|---|
| Prompt | What to do | required |
| Folder | The repository | the current folder |
| Check | Command that must exit 0 | the project type's test command (as in workflow templates) |
| Model, effort | Per task | your session defaults |
| Permissions | Allowed list, or **auto mode** (ticked per task) | allowed list |
| Limits | Turns, minutes | 20 turns, 45 minutes |
| Stages | Optional ([staged plans](staged-plans.md)) | one |

Tasks are made in the app and stored in `%APPDATA%\ccx\backlog.json`. A repository cannot supply them.

## A run

You press **Start** (or set a schedule). ccx takes tasks from the top, one at a time at first.

1. ccx creates the worktree and branch itself, so it knows the path and runs the check there.
2. A normal parked session works on the task and commits in the worktree.
3. The check runs. A failure goes back to Claude, up to 3 rounds, as in [workflows](../design/automation.md#w5-workflows).
4. Passed: merge (below). Otherwise the task is **parked** or **failed**, and the next one starts.

A run stops at your 5-hour and weekly ceilings, and when nothing is left. Runs restored after ccx restarts start paused.
While a run is working, ccx can keep Windows from sleeping (a setting, off by default).

## Permissions

- **Allowed list (default).** The task's `allowed_tools` is the only pre-approval; the default holds reads, edits inside
  the worktree, the check command, `git add` and `git commit`. Anything else parks the task with the permission card
  waiting, and the runner moves on. Answering it resumes the task.
- **Auto mode (ticked per task).** Claude Code's classifier approves routine actions. A call that still asks parks the
  task, and so does a classifier denial, so a task does not quietly work around one.
- `bypassPermissions` and `dontAsk` are refused. The runner never pushes and never switches branches.

## Merge

Passing tasks are merged into the branch the run was started on, one at a time.

1. If that branch moved, merge it into the task branch first and run the check again. A conflict parks the task.
2. Merge only when the main checkout is on that branch, has nothing staged, none of its uncommitted files are touched by
   the merge, and no session is mid-turn there. Otherwise the task shows **waiting to merge**.
3. `git merge --no-ff`, so each task can be reverted by itself. The worktree is removed afterwards.

**Held for review instead of merged:** a task with no check, and a task whose diff removes lines from existing tests or
changes what the check runs. The check is the only gate, so a task must not be able to weaken it and land.

## Batch review

One screen per run: every task as merged, held, parked or failed, with its diff, check output, turns and tokens.

- **Keep** marks it reviewed. **Keep all** does the lot.
- **Revert** makes a revert commit for that merge.
- **Send back** queues a follow-up task with your comment on top of the result.
- **Merge** for held tasks.

## Accounts

You tick which stored accounts a run may use. Each task is pinned to one through `cswap run` ([accounts](accounts.md)),
picked by room left. The active account is never switched. With none ticked, the run uses the active account and waits
at its ceiling for the reset.

## Parts

Stop for review after each part.

| Part | Scope | Done when |
|---|---|---|
| M12.0 | **Groundwork.** Built: a `worktree = true` workflow's check now runs in the worktree ([how](../design/automation.md#w5-workflows)); `ccx_git::add_worktree`; the cold-build figures; the [auto mode denial](../findings/cli-protocol.md#a-real-model-in-auto-mode-denials-borrowed-approval-and-crew-roles-2026-12-10) | A mock workflow's check sees the worktree's files; answers are in `findings/` |
| M12.1 | **Board and runner**, review only: nothing merges by itself | A mock run of three tasks ends with one passed, one parked on a permission and one failed, each in its own worktree |
| M12.2 | **Auto-merge and batch review** | Tests on real git repos: clean merge, moved branch, conflict, dirty main checkout, weakened test held, revert |
| M12.3 | **Ceilings, accounts, schedule, keep awake** | A mock run stops at the ceiling and moves only to ticked accounts |
| M12.4 | **Several tasks at once**, within `max_live`; merges stay one at a time | Two mock tasks overlap and merge in turn |
| M12.5 | **Measure** on real work (needs your OK for the account, turns and run time) | Figures in [../findings/measurements.md](../findings/measurements.md) |

## From M12.0

A real classifier denial asks nothing and the turn ends as a success, so the runner must read
`result.permission_denials` and not trust the result alone ([recorded](../findings/cli-protocol.md#a-real-model-in-auto-mode-denials-borrowed-approval-and-crew-roles-2026-12-10)).

What the [spikes](../findings/cli-protocol.md#unattended-permissions-and-worktree-rules-cli-21341-2026-12-10) change:

- A parked task stays a live process while its card waits (an answer after 60 minutes still worked). Closing it lets
  the turn carry on past the refused call, so the runner interrupts first if it has to close one.
- A task session gets `--settings <main checkout>/.claude/settings.local.json`, or your local allow and deny rules do
  not apply in its worktree. Passing the file brings your local allow rules with it, beyond the task's allowed list.

Answered ([figures](../findings/measurements.md#a-fresh-worktree-of-ccx-what-it-lacks-and-what-a-cold-build-costs-m120-2026-12-09)):
a worktree holds committed files only, and a cold build of ccx is about 4.5 minutes and 4 GB. So M12.1 gives each
**concurrent slot** one build folder that is reused from task to task (for Cargo, `CARGO_TARGET_DIR`), not one per task,
and a task can name untracked files to copy in (such as `.env`). Neither is measured with a warm folder yet.

## Code

- `ccx-workflow`: a task is a workflow run, so the runner, checks, budgets and records are reused; `backlog.rs` adds the
  queue, what runs next and which account.
- `ccx-git`: add worktree, merge preconditions, merge, revert.
- `ccx-app`: `chat/backlog.rs` (board, run, review). Off switch: `backlog`.

## Not part of it

Pushing, pull requests, tasks that create tasks, and running with ccx closed.
