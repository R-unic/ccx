# M14: plain language everywhere (planned)

ccx's wording and defaults assume a developer: "Allow Bash?", "Always allow in this project", "worktree", "rewind",
"MCP". M14 rewrites the places a non-developer meets first so they read in plain words, for everyone. There is no
mode and no toggle: one UI, written so a developer is not slowed and a newcomer is not lost.

It is the part of "Cowork" ccx can do. ccx drives the `claude` CLI, so this changes wording, defaults and layout of
ordinary Claude Code sessions; it does not touch claude.ai Chat or Cowork (a private API ccx must not call).

**Gain to prove:** a person who does not code finishes a file task (summarize a folder, edit a document, fill a sheet)
without a stop at a term or control they cannot read, and a developer's median clicks per task do not rise. Measure with
a scripted walkthrough (3 to 5 non-developers) plus click counts on recorded developer sessions. No gain is claimed
before that.

## Rules for every change

- **Raw detail stays one click away.** Every plain sentence has a **Details** link or tooltip with the exact tool name,
  input, command and file path. Shortcuts (Alt+Y, Alt+A, Alt+N) and their order do not change.
- **ccx writes no explanations of its own.** Plain wording is fixed UI text built from structured data (tool name,
  path, count). A command's meaning is shown only if Claude already wrote it (the tool call's description field).
  Replies stay attributed to Claude.
- **Nothing widens permissions without a click**, and no default becomes more permissive.
- **Wording is tested:** a test over recorded tool events fails when raw jargon appears outside Details.

## Changes

**Permission prompt** (`chat/cards.rs`, `permission_bar`). Today: "Allow Bash?", "Allow once (Alt+Y)",
"Always allow in this project (Alt+A)", "Deny with message".
- Title is a sentence about the effect: "Claude wants to change Budget.xlsx", "Claude wants to run a command",
  "Claude wants to read 3 files outside this folder".
- Buttons: **Allow**, **Always allow for this folder** (tooltip says in words what it covers and that Settings >
  Permissions undoes it), **Don't allow**, **Tell Claude what to do instead**. Shortcuts stay.
- A risk cue in words for the few cases that are risky (deletes, anything outside the folder, network), never a
  scary label on routine reads.

**Tool cards** (`tool_card.rs`). "Read 3 files", "Changed Budget.xlsx", "Searched the folder", "Ran a command", each
with Details for the raw call. Long tool runs collapse into one line per step.

**Start screen** (`new_session.rs`). "Which folder should Claude work in?" with recent folders and a picker. Git and
worktree choices move under **Options**; the Worktree button gets a plain label ("Work on a separate copy") and a
one-line reason. A row of example tasks replaces the empty chat.

**Files Claude touched.** A panel listing files Claude created or changed, each with Open, Show in folder and
before/after for text (reuses `ccx-diff`). A plain **Undo this turn's changes** beside it, backed by `ccx-checkpoint`
(what the code calls rewind).

**Errors and limits.** Usage limits, auth failures, a missing `claude` and network drops say what happened, what
Claude did or did not finish, and the one next step, before any code or error text, which moves to Details.

**Settings and menus.** Renames with the old term kept in the description for search ("Permissions" stays,
"Allowed tools" becomes "Things Claude may do without asking"); jargon-heavy pages (MCP, hooks, effort, crews) get one
sentence of what they are for.

**Plans.** The plan review card says "Claude's plan: review before it starts" with Approve, Change, Cancel.

## Open questions

- Document previews: Markdown and text render in pure Rust; docx, xlsx and pdf likely open in the default app.
- Whether a better default permission preset exists for file work; needs the CLI's options checked and a trial on a
  stored account (state account, turns and time first, per CLAUDE.md).
- How much of the prompt's risk cue can be derived from tool input alone, without ccx guessing at intent.

## Parts

Stop for review after each part.

| Part | Scope | Done when |
|---|---|---|
| M14.1 | **Built, not yet seen by users:** permission prompt and tool rows in plain words (`ccx-session` `transcript/plain.rs`), raw tool and input in a tooltip and the expanded row. Open: the jargon test over recorded events, the "outside this folder" risk cue, screenshots | Tests over recorded events; screenshots; shortcuts unchanged |
| M14.2 | **Built, not yet seen by users:** start screen (folder first, Options, example tasks) and plan card wording, described in [interface](../design/interface.md) | Screenshots; new-session tests |
| M14.3 | **Files panel and Undo**, then plain errors and limits | Mock scenario: edit, view diff, undo restores files; error texts tested |
| M14.4 | **Settings and menu wording** | Search finds old terms; docs updated |
| M14.5 | **Walkthrough and click counts**, recorded in `findings/` | If developers click more or newcomers gain nothing, revert the change that caused it |

## Code

`ccx-app` (`chat/cards.rs`, `tool_card.rs`, `new_session.rs`, `chat/plan.rs`, `chat/settings_pages.rs`, a files
panel), reusing `ccx-checkpoint` and `ccx-diff`. No new setting; each change is reverted by reverting its commit.

## Not part of it

A separate mode or toggle, calling claude.ai Chat or Cowork, OAuth tokens, ccx-written explanations or persona, and
`--dangerously-skip-permissions`.
