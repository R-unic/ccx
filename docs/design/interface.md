# Interface

Someone used to the Claude Code desktop app should know where everything is within seconds. Familiar means layout,
behaviour, shortcuts and vocabulary, never copied logos, names, icons or artwork. Shortcuts and settings are listed in
[../settings.md](../settings.md); open polish is in [../roadmap/features.md](../roadmap/features.md#interface).

## Layout

- **Sidebar** (Ctrl+B): new session, search, live and saved sessions with status marks, folder picker with pins, and
  buttons for Accounts, Git, Workflows and Settings. Saved sessions show their age (hover gives the rename button
  instead) under Today, Yesterday, Previous 7 days, Previous 30 days and Older; dragging reorders sessions
  within a date group.
- **Top bar:** session title, folder chip, branch chip.
- **Start screen** (before the first message): "Which folder should Claude work in?", with the current folder, up to
  three pinned or recent ones and **Choose a folder** (a folder's full path is its tooltip). In a git project, a
  **Work on a separate copy** switch (a git worktree) sits under the folders; the composer shows a chip for it only while it is on,
  or once a notice has replaced the start screen. After the first message the chip stays, greyed out, while the session
  works in a worktree under `.claude/worktrees`, including one that was resumed or taken over by a reload. New sessions start with the last choice (Settings > Code,
  **Remember separate copy**, turns that off); resumed ones are not affected. While another session is working in the
  same folder, a new one turns the switch on by itself and says why, and off again if that session finishes first
  ([sessions](sessions.md#separate-copy-for-a-busy-folder)). Composer chips that flip a setting (this
  one and Fast) show a switch; chips that open a list show a chevron. Below are four example tasks that fill the composer: coding ones in a
  git project, file and document ones elsewhere. The tasks and the composer's placeholder are picked at random from
  larger sets, and stay the same for that session.
- **No folder** (chat without a project): a button on the start screen and the first entry of the sidebar's folder
  picker. The session runs in an empty folder ccx owns (`%APPDATA%\ccx\chat`), shown as **No folder** wherever a
  folder name would be, with its own example questions and no git or worktree features, even if a parent folder is a
  repository. A short paragraph in the system prompt tells Claude not to explore the folder. The conversations are
  listed together, like any folder's, and **New session** from one starts another.
- **Plan review:** a sidebar right of the chat, in the [terminal](terminal.md)'s place and width until answered (its
  headings are one size smaller than in the chat): "Claude's plan: review before it starts", with **Approve** (then asks before edits), **Approve and
  allow edits**, **Approve in Auto mode**, **Change** (tell Claude what to revise; Esc) and **Cancel**.
- **Transcript:** a centred column (narrow, medium or wide). Messages show when they were written, also in a
  reopened session, with the date once that is not today. Tool calls are collapsed rows, grouped runs get captions
  ("Read 4 files, ran 2 searches"), thinking is one collapsed "Thought" row (with its word count and, for blocks watched live, how long it took: "Thought · 1.1s" when the model sent no text), back-to-back edits of one file share one
  card ("4 edits", their changes as hunks of one diff; a failed or unfinished edit keeps its own row), edits end in an
  Edited-files card with Undo, and a Jump to latest pill appears when scrolled up.
- **Spawned agents:** a call that starts another agent (Claude's `Agent`, Codex's `spawnAgent`) is an accent-tinted
  "Spawned agent" card, not a collapsed row, and stays on screen inside a collapsed run (whose caption counts
  "Spawned 2 agents"). It names the agent type, the task and any model other than the session's, and says where the
  agent stands: Working, Working in background (with how long, while the CLI lists it), Finished, Ended (off that list),
  Error or Stopped. A Codex card only says Started, as ccx is not told when that agent ends. The agent's own messages
  and calls are set in behind an accent rail.
- **Composer:** one card with attach and send, a status row below with model, effort, permission-mode and context
  chips that open popovers, `/` command menu and `@` file mentions. Both menus list every match, best first, in a
  scrolling list of eight rows (wheel, scrollbar or arrow keys). In a sent message a `/command` or `@file` token is
  highlighted and hovering it explains it: a saved prompt or skill shows its description, an `@file` shows the full
  path with size, "Folder", or "Not found in this folder". The status row stays on one line: when it is tight the
  chips drop their arrows and the detail ("Default ·", "Auto ·", Fast speeds; the model and effort tooltips keep it),
  then their labels shorten with "…", and in a very narrow window they are icons with tooltips (a label of three
  characters or fewer, such as "#1", stays).
- **Background tasks:** a card above the composer lists the shells and agents still running, each with how long it has
  run; agents come first and its title counts them apart ("1 agent running  ·  2 background tasks"). A row opens its
  output. **stop** on a row, or in the output view, ends that task (the CLI's `stop_task`
  request, and Claude is told); it is there only while the session's process is alive, and a refusal shows in the chat.
  A reopened session lists the tasks its file shows as unfinished, and only those whose output file something is still
  writing: a task stopped or lost with its process is not listed, and one that ends later leaves within a second.
- **Task list:** Claude's checklist sits above the composer while it is current. With open tasks it reads "Paused" only
  when nothing is working on it: between turns, a running background task keeps it shown as in progress. Steering often
  leaves several tasks marked in progress, so only the one started last spins and titles the card; the others show a
  dim mark as set aside. While work is left, all but the last two finished tasks fold into an "N earlier done" line that
  a click opens.
- **Dialogs:** Settings, Accounts, Git, Workflows, Prompts, Branches, Improvements, Token history, search and the quick
  switcher cover the window, one at a time: opening one closes the one before (`only_dialog` in `chat/pages.rs`). Esc
  closes an open list inside the dialog, then the dialog, and only with none open does it reach a card or the turn.
- **Click away:** popovers, the `/` and `@` menu, the folder picker and settings dropdowns close on a click outside them.
- **Context panel** (Ctrl+Shift+B): usage tips (when there are any, see [token-saving.md](token-saving.md#5-tips)), environment, plan usage, context, outputs, changes, git, branches, processes,
  workflows and improvements. The context section also lists every category of the CLI's `/context` report (system
  prompt, system and MCP tools, agents, memory files, skills, messages, compaction buffer, free space, and deferred
  tools outside the window), asked for with `get_context_usage` at process start and after each turn; during a turn, each
  model call's prompt size moves the difference between messages and free space. The meter's window size is the report's
  (the model's own, or the context window limit). Until the CLI
  answers it shows an estimate: system, tools and memory (the smallest prompt seen), messages and free space. Rows and
  bar segments are sorted largest share first; deferred tools come last. That bar replaces the plain context bar, which
  shows only when there is no breakdown.
  Compaction, manual or automatic, leaves a notice in the chat.

## Visual rules

- Every colour comes from theme tokens. Dark is the default; light gets the same care, not an inversion.
- Orange accent by default, used sparingly: primary button, selection, focus, active status.
- Calm contrast: surfaces step gently and borders are hairlines, but body text never drops below 4.5:1 and
  affordances below 3:1. `theme.rs` tests enforce the floors.
- In the light theme cards are lighter than the page and the sidebar is darker. One hover fill (`hover_bg`) shows on
  every surface, and a test checks that it does.
- Usage has one colour scale everywhere (`ui::level_color`, `ui::bar`): plain below 75 %, yellow from 75 %, red from
  90 %. Each window is coloured by its own figure.
- Settings and dialog pages use the shared widgets in `ui.rs`: `stepper` for numbers, `switch` / `toggle` for on and off,
  `segmented` for two or three choices, a dropdown for more, `field` around a text box, `kbd` for keys. Marks such as
  + − × are drawn icons (`ui::icon_path`), not font glyphs, so they sit level with the text.
- Emoji are Twemoji, built into the exe, not Segoe UI Emoji. GPUI on Windows draws only COLR version 0 colour fonts
  and falls back only to installed ones, so the font is that format and `vendor/gpui` carries a small change
  ([why](../../vendor/README.md)). Characters the text font has (digits, ©, ™) stay text. The window title bar is drawn
  by Windows and keeps its own.
- `ok`, `warn` and `danger` are locked, so a restyle cannot make a permission card look harmless.
- Animation runs only while something is happening and the window is active. No performance target may regress for
  looks.
- Nothing is cut off for good. A line cut with "…" (`ui::ellipsis`) shows its whole text on hover. Values you check
  before acting (hook commands, permission rules, instruction file paths) wrap in full, and long tool input or output
  has a "Show N more lines" toggle.
- Button and menu labels have no trailing "…": it read as cut-off text. Only progress labels ("Drafting…") keep it.

## Edit, cancel and rewind

- **Stop** (button or Esc) interrupts the turn; the process survives, partial output stays, pending permissions are
  denied.
- **Edit and resend** rewinds to just before a message and sends the new text.
- **Rewind** restores the conversation, the files, or both. The conversation is continued with
  `--resume-session-at` and `--fork-session`; the CLI's history files are never edited.
- **File checkpoints** (`ccx-checkpoint`): content-addressed snapshots taken before Edit, Write and MultiEdit,
  size-capped. A file changed by something else is not silently overwritten. Files a shell command (Python, sed, a
  redirection) wrote are caught through git, in a git folder only: at the start of a turn every file git shows as
  changed is snapshotted; at its end any other file git shows as changed and modified during the turn is added, with
  HEAD's text as its "before" (none for a new file). So it joins the Edited-files card and Undo, but a binary file, a
  folder outside git are not told apart; a file the guard ledger shows another session edited during the turn (and this
  session did not) is left off the card, for Claude and ChatGPT alike.
  The run summary counts a shell call that looks like it writes (`sed -i`, `>`, `write_text(`, `Set-Content`...) as
  an edit, not a command: a text heuristic on the command.

## Markdown

Replies are CommonMark with tables, strikethrough and task lists. Prose is drawn with typographic punctuation (curly
quotes, `--` as an en dash, `...` as an ellipsis). Code spans and blocks keep what was typed; a flag written in plain
prose (`--force`) is drawn with a dash, and selected text copies as drawn. A table column follows its `:---:` row. An
image is not drawn: its alt text, behind a picture mark, links to the source, or where a link around the image goes.
HTML comments are hidden (one that is never closed stays as text); other raw HTML shows as text. Code:
`ccx-md/src/parse.rs`, `md_view.rs`.

## Links

Links in replies (headings, paragraphs, lists, quotes, tables) are coloured; the one under the pointer gets the hand
cursor and a dotted underline, and a click opens it (`http`, `https`, `mailto` only). Resting 0.6 s on a web link shows
a bubble with the page's site, title, description and picture (Open Graph, then Twitter and plain HTML tags), or its
address when the page gives none. The page is requested by the hidden `curl.exe` that ships with Windows: no cookies,
size and time limits, redirects checked one by one, never a local or private network address. The `link_previews`
setting (Settings > Privacy) turns the bubble and the request off. Code: `select.rs`, `link_preview.rs`.

File paths are links too: in replies (prose, code spans, markdown links, code blocks), your messages, messages from
other sessions, thinking, and tool cards (the file named on the row, the diff's and Read's path, commands and output,
where they are underlined). `path:12:5`, `path:12-20`, `path#L12` and `path(12,5)` carry the line. A path is a link only
when it exists: looked up from the session's folder, its repository root, and, for a bare name such as `view.rs`, the
files the session's tools used (only when exactly one matches). Absolute paths may hold spaces; `/c/...`, `/mnt/c/...`,
`~/...` and a WSL session's Linux paths are understood. Network shares are never looked up.

A click opens the file in the editor at that line (`editor` setting); images and Office or PDF documents open in their
own app, folders in Explorer; Ctrl+click shows the file in Explorer. A click never runs a file: without an editor, a
script or program is only shown in Explorer. Code: `file_links.rs`.

## Brand mark

An original mark with no Anthropic names, logos or sunburst shapes. Files and regeneration are described in
`assets/brand/README.md`; the concepts it was chosen from are in `docs/ref/brand/`. Reference screenshots of the
official app, used for structure only, are in `docs/ref/`.
