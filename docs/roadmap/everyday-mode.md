# M14: everyday mode (planned)

A friendlier ccx for people who use Claude for documents, spreadsheets, research and file chores, not code. This is the
part of "Cowork" ccx can do: it is the same `claude` CLI underneath, so it is a different face on Claude Code sessions,
not claude.ai Chat or Cowork themselves (those run on a private API ccx must not call).

**Gain to prove:** a non-developer finishes a file task (summarize a folder, edit a document, fill a sheet) without
meeting a term, prompt or control they cannot read. Measure by a scripted walkthrough with 3 to 5 such users: tasks
finished unaided, and count of "what does this mean" stops. No gain is claimed before that.

## What changes for the user

- **Pick a folder, not a project.** The new-session screen asks "Which folder should Claude work in?" with a folder
  picker and recent folders. No git, worktree or branch wording; worktrees stay off.
- **Plain action cards.** Tool cards read as sentences ("Read 3 files", "Changed Budget.xlsx", "Ran a command") with the
  raw tool name, input and output behind a **Details** link. Shell commands get a one-line plain explanation only if
  Claude already wrote one in its reply; ccx never writes explanations itself.
- **Permissions as questions.** The permission prompt asks "Let Claude change Budget.xlsx?" with Allow once, Allow for
  this folder, Don't allow. Nothing widens without a click, as everywhere else in ccx.
- **Files first.** Files Claude made or changed collect in a panel with Open, Show in folder and a before/after for
  text and documents. Uses the existing checkpoint and diff crates.
- **Fewer controls.** Model, effort, terminal, backlog, crews and the usage graphs are hidden behind **More**. A
  starter row of example tasks replaces the empty chat.
- **Undo.** "Undo this turn's changes" restores from the checkpoint taken before the turn.

## How it is switched on

One setting, `everyday_mode`, per window or per session type: it changes presentation and defaults only. Sessions are
ordinary Claude Code sessions, so history, accounts, usage and resume all work unchanged. Off by default; the
new-session screen offers it once, and Settings can flip it back.

## Open questions

- Which preset of CLI flags is right (allowed tools, permission mode)? Needs a look at what the CLI offers and a trial
  on a stored account (state account, turns and time first, per CLAUDE.md).
- Document formats: how much preview ccx can render in pure Rust (Markdown and text yes; docx, xlsx, pdf likely open
  externally).
- Wording must stay Claude's: ccx chrome may be plain, but replies and summaries are attributed to Claude.

## Parts

Stop for review after each part.

| Part | Scope | Done when |
|---|---|---|
| M14.1 | **Folder-first start and hidden developer controls** behind `everyday_mode` | Preview screenshots of start screen and chat; settings test |
| M14.2 | **Plain action cards and permission questions** with Details | Tests over recorded tool events; screenshots |
| M14.3 | **Files panel and Undo** from checkpoints | Mock scenario: edit, view diff, undo restores files |
| M14.4 | **Walkthrough with real users**, recorded in `findings/` | Task completion and confusion counts; if no gain, the mode stays opt-in or is dropped |

## Code

- `ccx-app`: `new_session.rs` (folder start), `tool_card.rs` (plain cards), the permission prompt, a new files panel.
- `ccx-checkpoint`, `ccx-diff`: reused for Undo and before/after.
- `ccx-config`: the `everyday_mode` setting. Off switch: that setting.

## Not part of it

Calling claude.ai Chat or Cowork, any use of OAuth tokens, ccx-written explanations or a ccx persona, and
`--dangerously-skip-permissions`.
