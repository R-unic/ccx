# Session messaging and shared checkouts (messaging, conflict guard and build lock built; steps 4 to 9 planned)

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
- Two sessions in one folder get a warning. The worktree toggle is the only isolation.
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

## Step 6: commit only my changes (planned)

**Gain:** no hand-built patches in a shared file, and no race on the shared index. Commit and staging interference is the
largest category since ccx became the daily driver (296 of 594 flagged responses,
[figures](../findings/measurements.md#what-other-sessions-work-costs-conflict-guard-baseline-2026-12-08)). How much of
it this removes is not known.

Today the guard can only say that a file holds another session's hunks. Claude then has to write a patch for
`git apply --cached` itself, and anything it stages can be taken by another session's commit.

**Record.** The edit hooks already run before and after each edit. They also keep the file's content before and after, in
`%APPDATA%\ccx\guard\blobs\`, named by content hash, and the ledger line points to both. No git call is added at edit
time. Blobs are pruned with the ledger. Files over a size cap are not kept.

**Command.** `ccx commit-mine -m <message> -- <paths>`:

1. A file only this session claims is taken whole from the working tree, shell edits and formatting included.
2. A shared file is rebuilt: start from `HEAD`, and for each of this session's edits since the file's last commit, merge
   its change in (three-way: base = before, theirs = after). Snapshots and `HEAD` are compared in git's stored form, so
   line-ending and other filters do not show as changes.
3. A merge conflict (this session changed or touched lines another one wrote) refuses that file, names the other session
   and commits nothing.
4. The commit is made from a private index (`GIT_INDEX_FILE`), so nothing another session staged goes in, and
   `git commit` hooks run as usual. The shared index is then brought up to the new `HEAD` for those paths, keeping
   whatever another session had staged there.
5. The output lists what stayed uncommitted in each file and whose it is. Changes no session claims are called out,
   because they may be this session's own shell edits.

The working tree is never changed.

**How Claude learns of it.** The guard's two messages about shared files (before an edit, and on `git add`/`git commit`)
name the command instead of `git apply --cached`. Nothing is added to context otherwise.

**Limits.** Shell edits in a shared file cannot be split. Tests run on the working tree, so a commit of one session's
hunks is not proven to build alone. Deleting or renaming a shared file is refused. The command runs under the normal
permission rules, so it prompts unless allowed.

**Spike first:**

- How the command learns its session id: an environment variable in the shell tool, or a `PreToolUse` hook that adds
  it. A rewrite must not fight the output filter's or `rtk`'s.
- Whether the Post hook's `tool_response` carries the original content. If so, use it: another session can edit between
  the Pre and Post hooks.
- The added time per edit.

**Done when:** tests cover two sessions with separate hunks, overlapping hunks, a new file, CRLF files, another
session's staged change surviving, and a rejecting `commit-msg` hook leaving everything as it was. Off with
`conflict_guard`.

## Step 7: wait for the other session (planned, part of session messaging)

**Gain:** a session blocked by another's half-finished edit stops spending turns on it, and carries on by itself.

The CLI already has the mechanism: `SendMessage` with `notify_when_idle: true` sends one notice when the other session
next goes idle or exits, and with no message it costs that session nothing. ccx shows such notices as rows. So the work
is to get Claude to use it, and to keep the waiting session alive.

**7a:**

- The guard's line after a failed build, and its edit warning, say: if you are blocked on this, subscribe with
  `notify_when_idle` and end your turn. Do not poll or fix their files.
- A session with a subscription outstanding counts as having pending work: no idle exit, and picked last by `max_live`.
- Its sidebar row says **Waiting for <name>**, with a button to stop waiting.
- With `session_messaging` off, the guard's lines stay as they are today.

**Spike first:** that the notice reaches and wakes an idle `-p` session as ccx starts it, what the frames look like, how
long a subscription lasts, and what happens when the two sessions use different permission modes.

**7b, only if 7a falls short:** idle does not mean fixed. A session can end its turn with the files still broken, for
example to ask its user something. ccx would then wait for the ledger instead: send the follow-up once the blocking
files are committed or clean, or say that the other session stopped with them still changed. Two sessions waiting on
each other must be detected and both told.

**Done when:** a mock scenario shows the waiting session surviving idle exit and resuming on the notice. Measured by
broken-build episodes in `interference.py`, before and after.

## Step 8: dev servers and ports (planned, count first)

**Gain:** a session reuses a server another one is running, instead of failing on the port or killing it.

**Count first.** The scan lumps ports and servers with build locks (43 flagged since 2026-12-06, most of them possibly
locks, which step 3 handles). Split that category. If port and server episodes are rare, do not build this.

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

## Step 9: the build lock covers PowerShell (planned)

**Gain:** a build started from the PowerShell tool takes turns like any other. Today it is never locked, so it can run
over another session's build, and it is never handed back after a long wait. The failed-build line that names other
sessions' files is missing for it too. How often builds go through PowerShell is not counted.

The cause: the lock's hook groups have `matcher: "Bash"` and `Bash(...)` rules (`guard::hook_groups`), and the command
parser reads Bash syntax only.

**Spike first** (a real `claude` with probe hooks; state the account and number of turns before running it):

- Whether `if` rules such as `PowerShell(*cargo *)` filter like the Bash ones: case, a leading `*` matching nothing,
  and what happens to a command the CLI cannot parse. If they do not filter, the hook runs on every PowerShell call,
  and that cost is measured with `tools/guard_bench.py` before deciding.
- Which event follows a non-zero exit, a cancelled call and a refused one, so that every path releases the lock.
- The shape of `tool_input` (`command`, `timeout`, `run_in_background`) and its timeout defaults, which set when a
  holder expires.
- Whether another PreToolUse hook rewrites PowerShell commands. ccx's output filter and `rtk` are Bash only.

**Parser.** A PowerShell splitter beside `guard::segments` and `ccx_filter::split_words`, chosen by `tool_name`:

- `\` is a plain character (the Bash splitter eats it, mangling `C:\x` and `.\gradlew.bat`); the backtick escapes.
- Separators `;`, newline, `|`, and `&&`/`||` (PowerShell 7). A leading call operator (`& "C:\...\cargo.exe" test`) is
  dropped.
- `cd`, `Set-Location`, `sl`, `Push-Location` and `pushd` move the folder, in any case.
- `$env:CARGO_TARGET_DIR = '...'` names a target dir for the builds after it, like `export`.

What cannot be read (`Start-Process`, `cmd /c`, script blocks, variables as program names) passes without a lock, as
any hook failure does now.

**Hooks.** The same `ccx hook build-lock` on the same events with PowerShell rules. Both shells share one lock per
checkout, so no lock file changes. `PostToolUseFailure` for `ccx hook guard` gets the same rules.

**Advice.** Offer `cargo <sub> --target-dir '<shared target>/ccx-side' -p <your crate>` to both shells instead of the
`CARGO_TARGET_DIR=` prefix, which is not PowerShell syntax. The .NET command already works in both.

**Not part of this:** the commit guard (`git add`, `git commit`) is Bash only for the same reason. The parser would
serve it too; add it as a follow-up with its own tests.

**Done when:** tests cover the splitter cases above, a PowerShell build and a Bash build waiting for each other, release
after each ending event, and the advice for both shells; and a live check shows a PowerShell build waiting. Off with
`build_lock`. Measured by `lock` rows in `guard\log.jsonl`, which then record the tool.

## Order and measurement

9 first (it closes a gap in what is already shipped), then 7a (small), 6 and 4. Step 8 only if its count justifies it,
and 5 with X8. Each step has an off switch and logs its runs to `guard\log.jsonl`. Steps 2 and 3 are measured as
described above; run that measurement before shipping 6 or 7, so their effects can be told apart.
