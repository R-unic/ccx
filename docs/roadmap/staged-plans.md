# M13: staged plans (planned)

You approve a plan, and each stage of it runs in a fresh session instead of one session that grows. A check must pass
before the next stage starts.

**Gain to prove:** the same multi-step work for fewer tokens, with a pass rate no lower. Responses with over 200K of
context are 70 % of measured cost ([figures](../findings/measurements.md#where-tokens-go-by-context-size-m10-2026-12-06)).

**It can also cost more.** Every stage pays the starting context again (median 61K at the first response) and re-reads
the files it needs. Short plans will lose. M13.3 finds where it pays, and the offer is shown only there.

## From plan to stages

- Start from the plan review card (**Run in stages**), or from a [backlog](backlog.md) task.
- ccx splits the plan at its numbered steps or headings and shows the stages before anything runs. You can merge, split,
  reorder and edit them, and give each a check (default: the project's test command).
- A plan ccx cannot split stays one stage until you split it.

## A stage

A fresh session in the same worktree as the stages before it, given:

- the whole approved plan, and which stage this is;
- the notes of earlier stages: under 200 words each, with decisions, rejected approaches and your constraints (the
  M10.1 handoff note);
- the files earlier stages changed.

The stage works, runs its check (up to 3 fix rounds), commits, and writes its note as the last thing it does, while its
cache is warm.

## Pausing

Stages run through by default and stop on a failed check, a permission prompt or a usage ceiling. Each plan has a
**Pause between stages** switch; paused, you read the note and diff, and edit the remaining stages before continuing.

## With the backlog

One engine: a backlog task is a run of one or more stages. A staged plan started from a chat is a run of one task, and
merges and is reviewed the same way, except that it is **held for review** by default because you are there.

## Parts

Needs [M12.0](backlog.md#parts) first. Stop for review after each part.

| Part | Scope | Done when |
|---|---|---|
| M13.1 | **Fresh session per step** in the workflow runner, with notes carried forward and the pause switch | A mock three-stage run shows each session's exact first message; a failed check stops it |
| M13.2 | **Plan card to stages:** splitting, the stage editor, progress | Splitting is tested on recorded plans; preview screenshots |
| M13.3 | **Measure** against one session with auto-compact, on tasks of 2, 4 and 8 stages, with the [M10.0](context-and-quality.md#parts) benchmark and its quality scores (needs your OK for real turns) | The break-even is in `findings/`; if staged runs do not win anywhere, the feature stays opt-in or is removed |

## Code

- `ccx-workflow`: `runner.rs` gains new-session steps and notes; `stages.rs` splits a plan.
- `ccx-app`: the button in `chat/plan.rs` and the stage editor. Off switch: `staged_plans`.

## Not part of it

Stages running in parallel (see [crews](crews.md)), and ccx writing or changing a plan by itself.
