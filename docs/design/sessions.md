# Sessions

## Several live sessions (M4b)

Leaving a session parks it instead of killing it. The per-session fields are a `LiveSession`, swapped in and out of
`ChatView` with `swap_live!` (`chat.rs`, `chat/live.rs`).

- Parked sessions keep streaming. A permission request waits for an explicit click; switching never allows or denies
  it, and Stop applies only to the visible session.
- Sidebar rows show status (needs you, working, idle, stopped), with a "N need you" line and folder
  badges. Closing a busy or waiting session takes a second press.
- Moving to another folder closes a new session with nothing sent (stopping its prewarmed process) instead of parking
  it. Its text and attached files stay as that folder's draft; pasted images are not kept. A session with Remote Control
  on is parked as usual, as is one left for another session in the same folder.
- Opening a saved session that is already live switches to it.
- The saved list changes with the folder. Lists are kept in memory per folder and re-read in the background, and opening
  the folder picker reads the lists of the folders it offers. Only the listed folder's newest files are opened.
- Two live sessions in one folder get a warning (no locking). Worktree sessions are the real isolation. A session in
  `<repo>/.claude/worktrees/<name>` is labelled `<repo>/<name>` wherever the folder's name is shown (sidebar rows, panel,
  start screen), not by its generated name alone. In the folder picker such a copy is listed right under its repo,
  indented, when the repo is listed too (pinned and unpinned folders keep their halves).
- Live sessions are not persisted. After quitting and starting ccx again they show as saved sessions.
- A rebuild is not a quit. The new build takes over every running `claude` process, so nothing is `--resume`d and
  background tasks and running turns keep going (a turn that was mid-way ends in the new build). The restart waits only
  for pending permission requests and queued messages due to send when a turn ends. If the new build
  cannot take over, the old one stays open with its sessions. Sessions without a process come back as before, with
  their history, and resume on the next message. Quitting, a crash, idle exit, the session cap and closing a session
  still stop processes. How it works: [../architecture.md](../architecture.md).

**Resource limits.** `max_live` processes (default 4, 1 to 8); starting another stops the least recently active idle
one, and refuses when every other is busy or waiting. The stop is never silent: the first send only names the session
that would be stopped (its history is kept) and a second send confirms. Sessions with Remote Control on are picked
late, and one [waiting for another session](#waiting-for-another-session) last of all. Idle exit applies per session (Settings > Code, Never or 5 to 60 min, default 15; `--idle-exit` overrides it), but never to one with Remote Control on, because a
phone can only reach a running process.

**Sleep.** While ccx runs, window shown or in the tray, it asks Windows not to sleep the PC
(`ES_SYSTEM_REQUIRED`); the display may still turn off. Sleep chosen by hand (Start menu, power button) still happens.

### Separate copy for a busy folder

While another live session is mid-turn (working or awaiting approval) in the same folder's own checkout, a new session
that has sent nothing turns **Work on a separate copy** on (`auto_separate_copy`, on by default). It turns it off
again if, before anything is sent, no such session is left working, awaiting approval or running background tasks. A
click on the switch ends the automatic choice for that session. The start screen and the chip's tooltip say when the
switch is on for this reason. A warm process started for the shared folder is dropped. Sessions on their own copy,
workflow runs and sessions outside ccx do not count, and background tasks between turns do not turn it on. The copy
starts at the current commit, so another session's uncommitted changes are not in it.
With **Merge separate copies** on, its commits come back after each turn; otherwise use the Git card. Its cost, a cold
build where the project does not share a build output, is not measured.

### Claude starts before you press Enter

Starting `claude` takes longer than handing it a message, so ccx starts it ahead (Settings > Code > **Start Claude
ahead**, `prewarm`, on by default). The process sits idle and asks the model nothing, so it costs no tokens until you
send. From Enter to the model being asked ([figures](../findings/faster-2027-01-02.md#the-first-message)): a separate
copy of a large repository 2.27 s before and 0.07 s now, a reopened session 0.41 s and 0.04 s.

- **A new chat in a plain folder** gets its process as soon as it is open.
- **A new chat on a separate copy, and a reopened session,** get it once you begin to write (`start_while_writing`),
  because this start leaves something behind: the CLI makes the copy at once, and adds the title to a saved session's
  file again. The draft a session is opened with, or a lone `/word`, does not count as writing.
- **No message, no trace** (`ccx-session/src/early.rs`). When the process ends unused, the copy and its branch are
  removed, unless there is work in the copy. The saved session's file gets its old time back at once, so the session
  does not look just used. Copies that a crash left are removed at the next start, from a note per copy in
  `early-copies\`.
- **Never an old state.** If the main checkout gets a commit, or another app goes on with the saved session, the process
  starts over from there: while you write (looked at every 2 s) and again on Enter.
- **Not started ahead:** at the live session limit (a guess never stops another session), after a rewind, for a session
  another app is writing to (sending asks first), while "Merge and remove" runs, and for a copy that could not be taken
  back by name (the folder is itself a worktree or a submodule, or has no commit yet). ChatGPT sessions get the first
  kind only.

## Messages between sessions

Claude Code sessions on this PC can message each other (`SendMessage`, `ListAgents`). The CLI carries the messages;
ccx only shows them and passes on the person's answers. Setting `session_messaging` (Settings > Code, on by default,
new sessions):

- **Shown.** Sessions start with `--replay-user-messages`, so a received message reaches stdout. It shows as its own
  row with the sender's name, kept apart from the user's messages, live and when a saved session is reopened; search
  finds it. The CLI's notices (a peer went idle, a message of ours was not delivered) are rows too; the idle one is read
  from the session file ([below](#waiting-for-another-session)). `SendMessage`
  cards show the recipient and the whole message.
- **A turn of its own.** A message that arrives while the session is idle starts a turn nobody typed, as do an idle
  notice and a finished background task. ccx treats it like
  any other: busy until its result, with its own checkpoint so its edits can be undone. A parked session that receives
  one gets the sidebar's unread dot.
- **Named after the title.** Peers see a session by its title once it has one (ccx's rename or the CLI's generated
  title), set with `--name` on resume and `rename_session` while running. Never the first prompt, which the CLI would
  then keep as the title.
- **Held messages wait for a click.** ccx tells the CLI it shows held messages, so a message the CLI parks (for example
  from a sender with different permissions) waits with a preview instead of expiring. A card shows sender, reason and
  text with **Deliver to Claude** and **Drop**; Claude has not seen it. Nothing is answered automatically. A held
  message counts as needing permission: the sidebar, the tray notification and idle exit treat it so.
- **Off:** sessions start with `crossSessionInbound: "refuse"`, so they refuse messages.
- Only a running session can receive a message. Idle exit and the `max_live` cap still stop processes; ccx keeps none
  alive to be sent a message, only one that is waiting to hear from another session (below).

### Messages to another project

`ListAgents` names the other sessions but not their folders, so a title such as "bug and performance pass" reads as
being about whatever the reader works on. On 2027-01-01 a session in a Roblox library messaged a Minecraft mod's
session that way, which cost the second one a turn. With `session_messaging` on, two guard hooks (`guard_msg.rs`, new
Claude sessions, whether or not the conflict guard is on) close that:

- **Folders in the list.** After `ListAgents`, Claude gets each session's folder, marked where it is another project.
  Nothing is added when all of them are on the caller's project.
- **Refused once.** A `SendMessage` to a session on another project is refused, naming both folders. The same recipient
  goes through on the next try, since projects that depend on each other do talk.
- **Same project** is the same repository (its worktrees included), one folder inside the other, or either session
  having edited a file of the other's (from the guard's edit record).
- **Never touched:** replies (sent to the sender's address), messages to subagents and teammates, and a subscription
  with no message, which starts no turn.
- The folders come from the CLI's `sessions/<pid>.json` files, so sessions outside ccx count. The `.key` files beside
  them are never read.

ccx's own `send_message` does the same by folder (its `list_sessions` already shows them), and an answer to a message
received is never refused ([design](agents.md#messages-between-sessions-of-any-agent-built-2026-12-18)).

## Waiting for another session

A session blocked by another's half-finished work can subscribe to that session's next idle moment
(`SendMessage` with `notify_when_idle: true`) and end its turn; the CLI's notice then starts its next turn. ccx keeps
that session able to receive it (`transcript/peers.rs`):

- **Told when.** With `session_messaging` on, the guard's [edit warning and failed-build line](#conflict-guard) end by
  saying to subscribe and end the turn, not to poll or fix the other session's files. Only where one of the sessions
  named has a name to subscribe to. With it off, the lines are unchanged.
- **Counted as pending work.** A subscription is read from the `SendMessage` result (a refused call makes none). While
  one is outstanding the session is not stopped by idle exit, and the `max_live` cap picks it last; the cap's
  confirmation then says it will not carry on by itself.
- **So is an unanswered message.** A message sent to another session, with no subscription made, counts the same until
  that session writes back or an hour passes, since nothing says an answer is coming. An answer to a message received
  (sent to the sender's address) and a message to a subagent or teammate do not count.
- **Read from the file.** The CLI saves the notice and sends nothing of it to stdout, so while a wait is outstanding
  ccx looks at the end of the session file as each reply starts and as the turn ends. The row stands above the reply.
- **Shown.** Its sidebar row says **Waiting for <name>**, with **Stop waiting** under it.
- **Stop waiting.** The CLI has no way to cancel a subscription, so a quiet process is stopped (the next message resumes
  it). A session that is mid-turn, has background tasks or has Remote Control on keeps running, and the notice may
  still arrive.
- **A subscription ends** with the notice (idle, exited, expired or refused), with **Stop waiting** or with the
  process; there is no time limit. A rebuild hands waits over with the process.
- **Ended by ccx** (`peers_watch.rs`) when the session waited for is one of this window's and has been closed, or has had
  nothing running or queued for 60 seconds. An unanswered message just stops counting, with a row saying so. A
  subscription whose notice never came starts the turn the notice would have. A session of another app is left alone.

Idle does not mean fixed: the other session may end its turn with the files still broken. A session that is killed
(closed in ccx, or by a crash) sends no notice, so a waiter on one of another app holds until **Stop waiting**. The CLI's side is checked
with a real `claude` ([finding](../findings/cli-protocol.md#idle-subscriptions-cli-21330-to-21339-2026-12-08)); the whole
round trip in the ccx window is not ([roadmap](../roadmap/multi-session.md#step-7-wait-for-the-other-session-7a-built)).

## Hooks around a shell call

Everything ccx does around a Bash or PowerShell call is one process before it and one after it (`ccx hook shell
<part>...`, `hooks.rs`). The parts that are switched on are named on its command line and run in this order:

| Part | Before the call | After it |
|---|---|---|
| `commit` | other sessions' files in a `git add` or `git commit` ([conflict guard](#conflict-guard)) | |
| `bulk` | a big file printed whole ([bulk-output guard](token-saving.md#3-output-filter)) | |
| `search` | a search `rtk` would garble ([search guard](token-saving.md#searches-beside-rtk)) | |
| `rules` | a written rule that is still broken ([checks](automation.md#w6-self-improvement-loop)) | |
| `lock` | waits for another session's build, takes the [lock](#build-lock) | gives it back |
| `filter` | runs the command through the [output filter](token-saving.md#3-output-filter) | |
| `edits` | notes when and where the command starts ([shell edits](#conflict-guard)) | records the files it changed |

- **Started directly.** A hook with `args` is started by the CLI itself; one without goes through Git Bash, which takes
  several times as long. This needs Claude Code 2.1.139. An older one does not find the program and runs every call
  without ccx's hooks. All of ccx's hooks are started this way; ChatGPT's are not ([agents](agents.md)).
- **One process, not one per feature.** Hooks of one call run side by side, but each is a start of its own, and for a
  command the CLI cannot parse (a loop, a heredoc) it starts them all, whatever their `if` rule says: up to ten for one
  call before 2027-01-02. ccx's share of the wait per call fell from 119 to 19 ms for a plain command and from 322 to
  75 ms for a loop with a heredoc ([figures](../findings/faster-2027-01-02.md#every-shell-command)). To check after a
  change, without tokens: `python tools/spike_shell_hooks.py cost <ccx.exe>` and `says <ccx.exe>`.
- **A refusal is all that is said,** and a refused call takes no build lock. Otherwise the lines of all parts are joined,
  and the filter works on the command as the lock may have changed it.
- **Beside the `rtk` hook a command that ccx rewrites still runs.** Of several hooks that rewrite a call the CLI takes
  the one that ends last, so ccx's then waits for those started with it (at most 5 s; the CLI waits for them anyway) and
  passes its command through rtk ([figures](../findings/faster-2027-01-02.md#two-hooks-that-rewrite-one-call)).
- **The process after the call is `async`:** nothing waits for it. PowerShell calls have `rules`, `lock` and `edits` only.
- A part that fails says nothing and the others still run. Each has its own row in `guard\log.jsonl`. The hook names of
  an older ccx (`hook pre-tool`, `bulk-output`, `guard-bash`, `build-lock`, `rule-check`) still work, for sessions it
  started.

## Conflict guard

Sessions sharing a checkout learn about each other's uncommitted work before they collide with it (`guard.rs`,
setting `conflict_guard`, on by default, new sessions). Around edits and after a failed build it is `ccx hook guard`,
around shell calls the `commit` and `edits` parts of [`ccx hook shell`](#hooks-around-a-shell-call), all in the inline
`--settings`. It costs no tokens unless it has something to say:

- **Ledger.** After each `Edit`, `Write`, `MultiEdit` or `NotebookEdit`, the session and file go into
  `%APPDATA%\ccx\guard\edits.jsonl` (pruned to a week once it passes 1 MB).
- **Shell edits** (`guard_bash.rs`, the `edits` part). Files changed through Bash or PowerShell (`sed -i`,
  redirections, scripts, formatters) go into the same ledger, and nothing of it reaches the model. Just before the
  command starts, after any wait for the build lock, its window (session, start, checkouts from the folder, `cd` targets
  and absolute paths) is written to `guard\bash\`, with no git. After the call (done or failed), an async process runs
  `git status` in those checkouts and records each changed or untracked file modified inside the window. If it finds no
  window it waits up to 5 s for one (`no_window` in the log if none comes), which only a session started by an older
  ccx needs: there the hook before the call was async too.
  It never guesses between sessions. It leaves out a change made while another session's shell call in the same
  checkout was open, or one whose writer an `Edit` record in the window already names. Builds and tests (the build
  lock's tools) and background commands are not tracked, and deletions are not seen.
- **Before an edit.** If another session edited the file, git still shows it changed, and that edit came after the
  file's last commit, Claude gets one line of context: who, how long ago, and the name to message
  (`SendMessage`). Once per file per session. The edit itself goes ahead. Outside a git repository only edits from the
  last hour count.
- **A file seen clean settles older claims.** When this check finds other sessions' edits on record but git shows the
  file as committed, it adds a `clean` line to the ledger, and every edit of the file from an earlier second stops
  counting, for the edit warning, the commit guard, the failed-build line and `commit-mine` alike. Before
  (2026-12-11), the session's own first edit made the file dirty again, its second edit revived a 13-hour-old edit
  whose changes were long gone, and the guard named that session on every later edit, `git add` and `git commit` of
  the file.
- **Before `git add` and `git commit`** (also `rtk git commit` and `git -C x commit`).
  It follows `cd` and `-C` through a chain (and subshells) and works out which files the command would stage or commit:
  named paths and folders, `-A`, `-a`, or what is staged (including what an earlier `git add` in the chain stages).
  Redirections, comments and heredoc bodies are not taken for paths or commands, and dry runs are ignored.
  - Files that only another session changed and that the command sweeps in unasked (`-a`, `.`, a folder, a glob, or
    what is already staged) are **refused once** with their names. The refusal is remembered per checkout and file
    set, with the time of the other session's last edit, not per command text: a retry that takes the same files goes
    through however it is worded (another `| tail`, a new message, two commands instead of one), because the user may
    want them. A new edit by the other session makes it a new refusal. (Before 2026-12-11 the memory was the exact
    command, so a retry with a different `| tail -3` was refused again: three wasted turns in one retro.)
  - A file the command names one by one (`git commit -- b.rs`, `git add b.rs`) was chosen on purpose, so it gets a
    warning that only the other session changed it, never a refusal.
  - A file the other session edited with an edit tool, but whose content on disk is no longer what that edit left (a
    generator or build rewrote it, which the ledger does not see: build commands are not tracked), gets a warning
    instead: the owner on record has no exact claim on it. An edit whose result was not stored (a shell edit, a file
    over 2 MB) cannot be compared and keeps its claim.
  - Files both sessions changed get a warning that a path commit takes all their hunks, naming
    [`ccx commit-mine`](#commit-only-my-changes) as the way to take only one session's.
- **After a failed build or test.** On `PostToolUseFailure` (one hook for both shell tools, which picks the builds out;
  it runs whether or not the lock is on), Claude gets one line naming the other sessions with uncommitted edits in the checkout, and their
  files (six each, then a count). The line says that if the errors are in those files, they may be partway through a
  change and belong to that session. It is said again only when the set of sessions and files changes. An interrupt is
  not a failure. Checked with a real `claude`: the model then chose to leave the file and ask
  ([finding](../findings/cli-protocol.md#hooks-after-a-failed-bash-call-cli-21339-2026-12-08)).
- **Names.** The app writes the running sessions and their peer names to `guard\peers.json` when they change. A
  session ccx no longer runs is named by its id. The file is ignored once the ccx that wrote it has exited.

Limits: sessions started outside ccx, and the shell edits left out above, are not in the ledger. The guard then says
nothing and never guesses. Any failure prints nothing, so the call goes ahead as without ccx. `CCX_NO_GUARD=1` turns it off
for one session.

## Commit only my changes

`ccx commit-mine -m <message> -- <paths>` (`commit_mine.rs`) commits the calling session's part of the named files,
so a shared file needs no hand-built patch. It works for Claude and ChatGPT sessions; each hears of it from the guard's two messages about shared files (before
an edit, and on `git add`/`git commit`), which name it with ccx's full path. Nothing else is added to context. It runs
under the normal permission rules, so it prompts unless allowed.

**What is recorded** (`guard_snap.rs`). The guard's edit hooks keep each edited file's content before and after in
`guard\blobs\`, and the ledger line names both. No git call is added. The "after" is the tool's own input applied to
the "before" when the disk says otherwise, so another session's write while a permission prompt waits is not taken as
this one's. Files outside a repository or over 2 MB are not kept.

**What goes in**, per file (a folder takes the changed files under it):

| File | Taken |
|---|---|
| No other session has a pending edit in it | The whole working-tree file or deletion, shell edits and formatting included. Called out if no session has it on record at all |
| Shared | `HEAD` plus each of this session's pending edits, merged three ways (base = before, theirs = after) in git's stored form, so line endings do not show as changes |
| Shared, and some of this session's part was made by shell commands | The working-tree file with each of the other sessions' pending edits taken back out, newest first (base = after, theirs = before). Whatever is in it on no session's record goes in too, and the report says so |
| Only another session changed it | Left out |

- **A file that cannot be split is left out, and the rest is committed.** That is a file only another session
  changed, one whose changes touch lines another session wrote, a shared one whose shell edits cannot be split (the
  other session's edits are not all on record either, or do not come out cleanly), and a shared one that was deleted
  or renamed. The report lists each under "left out of the commit" with the reason and the `git commit -- <file>`
  that takes it whole. Named paths with no changes, or that do not exist, are skipped with a note. Only when nothing
  is left to commit does it commit nothing and exit 1. (Before 2026-12-11 one such file stopped the whole commit: in
  transcripts since 2026-12-07, 16 of about 52 runs committed nothing, and where Claude went on, its next call was
  the same command without the file.) The log records a run that left files out as `partial`. Setting
  `partial_commits` (Settings > Code, on by default, read on every run) turns this off: then any such file, or a
  named path with no changes, commits nothing.
- **Shell edits in the same call.** A shell edit reaches the ledger when its call ends, so in
  `sed -i ... && ccx commit-mine ...` the commit would come first and see the file as the other session's alone. Run
  from Claude's shell, `commit-mine` first records what this session's still-running shell calls have changed in
  the checkout, by the same rules as the hook, and the call's own hook then finds those files already on record. Seen with a real `claude` on 2026-12-11, which
  chained the two exactly so. Skipped when the guard is off.
- **Nothing is committed** while a merge, rebase, cherry-pick or revert is in progress.
- **Private index.** The commit is built on its own index (`GIT_INDEX_FILE`), so nothing another session staged goes
  in, and git's commit hooks run as usual. If `HEAD` moves meanwhile it is built again. The shared index is then
  brought up to the new commit for those paths, keeping what was staged there; a staged change that clashes is
  unstaged and said so.
- **The working tree is never written.** The report lists what stayed uncommitted in each shared file, whose it is, and
  whether some of it is on no session's record.
- **Pending** means not yet committed: since the file's last commit that was not a partial `commit-mine`, and, for the
  session that made one, since that. So the other session's claim survives the commit, and it can take the rest.

Limits: shell edits in a shared file are split only when every pending edit of the other sessions in it is on
record. A commit that left a file out may not build alone until that file follows. Tests run on the working tree, so a commit of one session's hunks
is not proven to build alone. Amending or rebasing a partial commit makes it count as a full one. Checked with a real
`claude`: told to use it, it reads what was left out and asks before taking the rest
([finding](../findings/commit-mine-real-claude-2026-12-11.md)). Not yet checked: that Claude takes up the command when
only the guard names it ([roadmap](../roadmap/multi-session.md#step-6-commit-only-my-changes-built)).

## Build lock

One build or test at a time per checkout, across sessions (`build_lock.rs`, setting `build_lock`, on by default, new
sessions). It is the `lock` part of [`ccx hook shell`](#hooks-around-a-shell-call), sees every shell call and picks out
the builds itself: `cargo`, `dotnet`, `go`, `npm`, `pnpm`, `yarn`, `gradlew`, `gradle`, `mvn`, `mvnw`, `make`,
`msbuild` and [`ccx check`](agent-tools.md). Version and help queries, `cargo fmt` and other non-builds pass straight through. It looks past `rtk`,
`rtk proxy` and `ccx filter --`: Post hooks see the command after `rtk` or ccx's output filter rewrote it, so
without this a failed or finished build never released its lock and the next session waited until it expired.

**Given back** on `PostToolUse`, `PostToolUseFailure` and `PermissionDenied`, by the process after the call, which no
call waits for. The app also releases a call's lock when its result arrives.

**Both shell tools.** Bash and PowerShell calls share one lock per checkout; each tool has its own hook groups. A
PowerShell command is read with its own syntax (`shell.rs`): `\` is a plain
character and the backtick escapes; it splits at `;`, newlines, `|`, `&&` and `||`, but not inside script blocks or
`$(...)`; a leading call operator (`& "C:\...\cargo.exe" test`) is dropped; `cd`, `Set-Location`, `sl`, `Push-Location`
and `pushd` move the folder; `$env:CARGO_TARGET_DIR = '...'` names the output of the builds after it. What cannot be
read (`Start-Process`, `cmd /c`, script blocks, a variable as the program) runs without the lock. Shell-edit tracking
and the failed-build line below read PowerShell the same way; the commit guard reads Bash only. Checked with a real
`claude`: the PowerShell rules filter, and a PowerShell build waited for another session's
([finding](../findings/cli-protocol.md#hooks-on-the-powershell-tool-cli-21339-2026-12-08)). The PowerShell tool's
default timeout is taken to be the Bash tool's.

- **PreToolUse** waits, polling twice a second, while another session holds the lock of the command's checkout (its
  git root after any `cd`). It then takes the lock. After 10 minutes it runs anyway. A wait of a second or more is
  reported to Claude in one line, with the other session's name and build command (the build itself, not the rest of its
  chain), so the delay is not mistaken for a slow build.
- **A long-blocked build is moved or handed back.** Once the other session's build has run 30 s, counting the time
  it had already run when this call arrived plus the time spent waiting (so a build found 40 s old is acted on at
  once, not after another 30 s), a locked build is either **rewritten** into separate output (next item) or
  **refused** with the other session's build command, a note that nothing in the call ran (file edits included) and
  what to do instead. A refusal comes once per session for each
  blocking build: the same command sent again waits. Whether this beats waiting is not measured. The guard log
  before this rule (2026-12-09): 94 contended calls, 62 waited (median 69 s, longest 413 s) and 32 were handed back
  after a fixed 30 s.
- **The rewrite costs no turn.** When every build in the command is a `cargo` (build, check, test, clippy, run,
  bench, doc, `nextest run`) or `dotnet` (build, test, publish, pack, run) call of one tool in one checkout, none
  names an output of its own, the hook returns the command with `updatedInput`: `--target-dir '<dir>'` (or
  `--artifacts-path`) goes right after each subcommand and the rest is untouched (`cargo -q test -p x 2>&1 | tail`
  becomes `cargo -q test --target-dir '<dir>' -p x 2>&1 | tail`). The builds may be anywhere in a chain (`;`, `&&`,
  `||`, `|`, newlines), behind `cd`, `rtk`, `rtk proxy`, `ccx filter --`, `NAME=value` prefixes or a PowerShell call
  operator, and the program may be a quoted path (`& "C:\...\cargo.exe" test`). Only the split is read here, in a
  small scanner that gives up (and leaves the refusal) on backticks, `$(...)`, parentheses, braces, a lone `&` and
  open quotes. The rewritten text is then read back with the lock's own parser, and used only if it finds the same
  builds in the same checkouts, all locking the separate dir. One line of context says it moved. The hook takes the
  lock of the separate dir, which the release hook (it sees the rewritten command) finds again. The normal
  permission check runs on the new command. `go`, `npm`, `yarn`, Gradle, Maven, `make` and `msbuild` have no flag
  that moves their output, so they are never rewritten. The `rtk` hook rewrites builds too, but ccx's command is the one
  that runs ([how](#hooks-around-a-shell-call)). A hook of your own that rewrites builds can still win: the build then
  runs as written beside the other session's, which cargo's own lock on its output dir keeps safe.
- **Only a warm side dir is used.** The `ccx-side` output is rewritten into or offered only if it already holds a
  build. A first build there is a full one (minutes for a workspace this size), which costs more than waiting, so a
  cold dir is not used and the call waits.
- **Only a warm side dir is offered.** The `ccx-side` output is offered only if it already holds a build. A first
  build there is a full one (minutes for a workspace this size), which costs more than waiting, so a cold dir is not
  offered and the call waits.

  The lock itself is not tied to Rust or to ccx's own repository: it covers the twelve tools above in any project,
  and only the way round it differs per tool.

  | Blocked command not rewritten | Offered |
  |---|---|
  | `cargo build`, `test`, `check`, `clippy`, `nextest` | `cargo <sub> --target-dir '<shared target>/ccx-side' -p <your crate>` (runs in both shells) |
  | `dotnet build`, `test`, `publish`, `pack` | `dotnet <sub> <your project> --artifacts-path '<checkout>/bin/ccx-side'` (.NET 8 SDK or later) |
  | Everything else (`go`, `npm`, `yarn`, Gradle, Maven, `make`, `msbuild`, other `cargo`/`dotnet` subcommands) | No way round: do work that needs no build first |

  The shared target is `CARGO_TARGET_DIR`, else `target-dir` in `.cargo/config.toml`, else `target`. Both `ccx-side`
  dirs sit where the project already ignores build output, and are kept between sessions. The first build there is
  made by the owner or a session on purpose (for example `cargo build --target-dir <shared>/ccx-side`); the lock never
  starts it.
- **A build with its own output dir** (`CARGO_TARGET_DIR=`, `--target-dir`, `--artifacts-path`) shares no output with
  the checkout's builds, so it locks that dir instead. Naming the shared dir (for .NET, `artifacts`), or a chain that
  also builds there, locks the checkout.
- **PostToolUse, PostToolUseFailure and PermissionDenied** release it. An interrupted call, and one refused after
  the lock was taken (by a hook of your own, or by you at the permission prompt), get none of these. So the app also
  releases a build's lock when that call's `tool_result` arrives, which every call gets however it ended (logged as
  `call_end` when it found a holder), and every lock a session still holds when its turn ends (`turn_end`). A holder
  whose release never came (sessions outside ccx, a crash) expires when its call's own timeout has passed, plus a
  minute.
- A session's own parallel builds never wait for each other. A background build waits but holds nothing: the CLI
  reports it finished as soon as it starts.
- Locks are in `%APPDATA%\ccx\guard\locks\`, one file per checkout. `CCX_NO_BUILD_LOCK=1` turns it off for one
  session.

The lock is taken before the permission prompt. A build waiting for your approval therefore holds it, and the
other sessions wait too.

Both features log every run (hook, outcome, time inside, characters added, and the tool) to `guard\log.jsonl`.
`python -I tools/usage_audit/guard_report.py` sums it up, and `tools/guard_bench.py` times each path. The figures
are in [measurements](../findings/measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08).

## Background efficiency

- Parked sessions apply events to their transcript but skip markdown refresh, row measuring and list splicing; that
  work is paid once on switching back.
- Wakes from parked sessions are coalesced to at most one per 150 ms, so a background permission can show up to 150 ms
  late. The visible session wakes at once.
- Every `claude` process tree runs at normal priority, parked or not, so leaving a session does not slow its work. The
  ccx process itself runs above normal to keep the window responsive; its children do not inherit that.
- The animation ticker does not redraw while the window is unfocused or minimised.

These have not been profiled: see [../roadmap/performance.md](../roadmap/performance.md#multi-session-cpu-and-ram).

## History

`ccx-history` reads `~/.claude/projects` and never writes to it. Pins, archive, names, the last folder and per-folder
environment variables are in `state.json`. Renames are ccx's own; CLI `custom-title` lines are read.

A reopened session draws the images the file holds: a tool result's (Read on a picture, screenshots) under its row, and
those attached to a message with that message. A message of only images keeps its row. The file has no names for
attached images, so their full-size view has no caption there. A ChatGPT thread gives back attached images only.

## Accounts (M5)

- `ccx-accounts` wraps `cswap list/status --json`. The Accounts page and composer chip show 5-hour and weekly bars,
  plan, and a stale marker with the cached age.
- The Accounts page has one section per provider (`chat/accounts/providers.rs`): **Claude** (cswap accounts, auto-switch;
  without cswap, the one login `claude` holds with a Sign in button) and **ChatGPT** (the one login Codex holds: yes/no
  status from `codex login status`, Sign in through `codex login`, no list or switching). Each heading has a state chip. While a ChatGPT sign-in
  waits, the card shows the page link the CLI printed (Open, Copy link) and, for **Use a code** (`codex login
  --device-auth`, which opens no browser), the one-time code with Copy code. **Sign out** runs `codex logout`.
  Opening the page re-asks both CLIs; `codex` only once ChatGPT is in use in this run, and until then the section reads
  "Not checked" with a **Check sign-in** button ([agents](agents.md#saved-chatgpt-conversations)). ccx never reads either login.
- **Switch** always asks first and shows the exact command.
- **Remove** (✕ on a non-active account) asks first, then runs `cswap remove <n>` and answers its `[y/N]` prompt. cswap
  exits 0 when it cancels, so success is checked by re-listing. The active account has no remove button: switch away
  first.
- **Auto-switch** runs `cswap auto --json` and never reimplements its logic. It is off at every start, has a watch-only
  dry run, is controlled in Settings > Accounts (the account chip opens it), and carries a note that rotating accounts around limits may put them at risk under Anthropic's terms.
- After the active account changes, live sessions restart with `--resume` on their next message. A working session
  finishes its turn first. The running `claude` does not wait for that restart: it uses the new login from its next
  request, mid-turn included, and rewrites its whole context on the new account's cold cache. The confirm box says so,
  with the live sessions' total context, and while any session is mid-turn or running background tasks it offers
  **Switch when idle**, which holds `cswap switch` until all of that is done, including 30 s after the last background
  task ended (the account row shows "When sessions are idle"). A task that never ends, such as a dev server, holds it
  until you pick the account again and choose **Switch now**, which switches immediately, stopping any session pinned to
  the target.
- **A restart never cuts work off by itself.** Account moves, changed settings (effort, Ultracode, plugins), the
  new-session hook, the idle exit and the live-session cap leave a process alone while it is mid-turn, has a permission
  card or held message, runs background tasks (or one ended under 30 s ago), or (except the cap) waits for another
  session. A changed setting applies once that is over, or on your next message, which stops the background tasks. A
  session with background tasks cannot be deleted until they end or it is closed.
- **Usage-limit modal** (`chat/limit.rs`): which limit, reset countdown, switch option, and an auto-continue checkbox
  that starts ticked for every hit. While it stays ticked, "Continue" is sent 30 s after the reset (or every 15 min if
  no reset time is known), at most 4 times. With the card closed, a banner above the composer has the same checkbox and
  "Continue now".
- **Wrap-up past a limit**: while the CLI lets Claude run past a used-up limit (`rateLimitGraceActive`), a warning row
  marks where it began and a banner above the composer says so, mid-turn included, with the reset time and whether usage
  credits take over. The banner goes at the reset, on an account switch, or when a later event drops the flag; a refused
  turn replaces it with the limit modal.
- **After a wrap-up**: a turn that succeeds during one, with no usage credits to carry on, may have left work. It holds
  the message queue and shows the banner with "Continue at reset" ticked (no modal). Continuing, automatically or with
  "Continue now", releases the queue, so queued messages follow once that turn ends cleanly. A workflow run pauses as it
  does for a refused turn.
- **Per-session accounts:** a session can be pinned to an account other than the active one and runs through
  `cswap run`. Switches leave it alone, except a switch to its own account, which stops it first. See X8 in
  [features.md](features.md).
- Account tagging, pre-flight warnings, routing and forecasts are X8 and X10 in [features.md](features.md).

## New session from Remote Control (M7, experimental)

A prompt from a phone starting with `ccx new ` opens a fresh session in the same folder **without spending tokens in
the parent**. A `UserPromptSubmit` hook (`ccx.exe hook new-session`) hands the prompt to the running ccx over a
loopback socket with a random token (`new_session.rs`, `chat/rc_spawn.rs`) and blocks it, so the model never sees it.
No MCP tool is used, because its schema would cost tokens every turn.

The new session inherits the parent's permission mode, has Remote Control on, and is parked so it does not steal the
window. At the live cap it refuses and stops nothing. If the hook cannot reach ccx, the prompt passes through
unchanged. Off by default (`rc_new_session`). The hook starts a process before every prompt (about 20 ms), so it is
added only to processes with Remote Control on. Turning Remote Control on for a process started
without the hook restarts it with `--resume` (same session) so that `ccx new` works. An idle process restarts at once.
A process that is mid-turn, has a permission card open or runs background tasks restarts as soon as none of that is
true, parked or not, and 30 s after the last background task ended (the CLI starts a turn for the task's completion
notification a moment later; a restart in between lost it and left the resumed session idle, as found 2026-12-09).
The same 30 s applies to the restart that moves a session to another account. So the turn is never cut off. Turning Remote Control off again before then cancels the restart.
The owner reports that turning it on mid-turn works (2026-12-09). Whether the Remote Control link stays the same across that restart is not verified, so a phone that connected during
the turn may need the new link.

## WSL folders (unverified)

A folder under `\\wsl$\<distro>` or `\\wsl.localhost\<distro>` runs `claude` inside that distro:
`ccx_proc::wsl::wrap` builds `wsl.exe -d <distro> --cd <linux path> --exec bash -lc 'exec "$@"' ccx env K=V… claude …`
(a login shell for `PATH`, stream-json over the same pipes). ccx's hooks are left out because they are Windows
commands. Only unit tests cover this; see [../roadmap/verification.md](../roadmap/verification.md).

## When the window freezes

For 20 seconds after a session is closed ccx checks that the window still answers. A freeze of 0.7 s or more is written to
`%APPDATA%\ccx\logs\ccx.log` as `UI thread stalled; last step: ...`, followed by how long it lasted.
