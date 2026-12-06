# Session messaging and shared checkouts (planned)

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

- The CLI (2.1.337) has `ListAgents` and `SendMessage` between local sessions, and ccx's stream-json sessions register
  for it (`~/.claude/sessions/<pid>.json` and a named pipe). Transcripts show it in use. **ccx writes no transport.**
- ccx does not show it. A received message is a `user` turn marked `isMeta` with `origin.kind: "peer"`: history drops it
  (`is_meta`), and live `Event::User` reads only tool results. Claude's reply appears to come from nowhere.
- ccx passes no `--name`, so peers see derived names such as `ccx-d2`.
- Two sessions in one folder get a warning. The worktree toggle is the only isolation.
- `.cargo/config.toml` here sets an absolute `target-dir`, so even worktrees of ccx share one build output.

Messaging alone will not remove most of the table above: a session has to know there is a conflict before it can ask
about it. Steps 2 and 3 deal with the conflicts; step 1 makes the conversations visible.

## Step 0: spike (owner's OK first)

Active account, haiku, about 6 turns, about 5 minutes. Two sessions with ccx's exact arguments. Record fixtures
(scrubbed) and answer:

- Does the received message appear on the receiver's stdout, with and without `--replay-user-messages`?
- Does an idle `-p` session wake and run a turn when a message arrives? What does ccx see first?
- Different permission modes hold a message for the user's approval. How does that reach a stream-json host? If it does
  not reach it at all, ccx says so in the UI and does not guess.
- Does `--name` set the peer name, and can a running session be renamed?
- Does ccx's idle exit remove the session from `ListAgents`?

## Step 1: messaging in ccx

- Parse peer turns (live and from history) into an item showing sender and text, kept apart from the user's own
  messages. Copy and search include it.
- `SendMessage` and `ListAgents` get their own tool cards: recipient and first line.
- Spawn with `--name` taken from the session title, so peers are recognisable.
- Sidebar: mark a parked session that has received a message; follow the existing permission and busy states.
- Held messages: a click to deliver or drop, if the spike finds a channel for it. Nothing is auto-approved.
- Idle exit and `max_live`: a stopped session cannot be messaged. Say so; do not keep processes alive for it.

Tests: fixture replay for the live and history items; argument list with `--name`.

## Step 2: tell a session about a conflict before it hits it

A **ledger of who changed what**: ccx already sees each live session's `Edit` and `Write` calls. Keep
`path -> (session, time)` per repository, cleared when the file is committed or reverted. Hooks ask the running ccx over
the loopback socket used by `new_session.rs`. No tokens are spent unless there is a conflict.

- **Before an edit** (`PreToolUse` on `Edit|Write`): the file has uncommitted changes from another session. Add one
  line: who, how long ago, and the name to message. Once per file per session.
- **Before `git commit` or `git add`** (extend the existing Bash hook): refuse when the commit would include files only
  another session changed, and name them. A file both changed gets a warning, since a path commit takes all hunks.
- **After a failed build or test:** if other sessions have uncommitted edits, add one line listing those files, so the
  failure is not debugged as the session's own. Spike which hook event fires on a failed Bash call first.

Limits: edits made through Bash, and sessions started outside ccx, are not attributed. ccx says "unknown", never
guesses. If a hook cannot reach ccx, the call passes through unchanged.

## Step 3: one build at a time per checkout

The Bash hook wraps known build and test commands (`cargo`, `gradlew`, `npm test`, …, configurable per folder) in
`ccx lock -- <cmd>`, a named mutex keyed on the checkout. A waiting call prints who holds it. The wait counts against
the Bash timeout, so cap it and then run anyway with a note. A crashed holder releases the mutex. Ports and game servers
are not covered.

## Step 4: isolation that is easy to take

The only real fix for half-finished edits.

- When a second session starts in a folder where another is busy, offer **Start in a worktree** (a click, not a
  default).
- On finishing, offer **Merge and remove** in the git panel; conflicts stop and are shown.
- Give each worktree its own build output where the project pins a shared one (here: set `CARGO_TARGET_DIR`). Record
  the disk and cold-build cost before keeping this.
- Rules that say "commit on the current branch" mean the worktree branch there; check that Claude follows them.

## Step 5: across accounts

Each `cswap run` config dir has its own `sessions/` folder, while `projects/`, `skills/` and `commands/` are linked to
the default one. Sessions on different accounts therefore probably cannot see each other. After
[X8](accounts.md), try linking `sessions/` too (a directory junction): the pipes are local to the machine, so discovery
may be all that is missing. Spike before building, since it edits cswap's folder and cswap may undo it. Steps 2 to 4
work across accounts regardless, because they live in ccx.

## Order and measurement

0, 1, 2, 3, 4, then 5 with X8. Each step has an off switch. After steps 2 and 3, rerun the scan on two weeks of new
transcripts and record it in [measurements](../findings/measurements.md) next to the baseline, with the hooks' added
latency per call. Remove what does not move the numbers.
