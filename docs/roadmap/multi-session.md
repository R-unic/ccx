# Session messaging and shared checkouts (steps 0 to 3, 6 and 7a built; the rest of 4 to 9 planned)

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

## Step 7: wait for the other session (7a built)

7a (2026-12-08) is built: see [design](../design/sessions.md#waiting-for-another-session). A mock scenario (`wait`)
shows the waiting session surviving idle exit and resuming on the notice. Still open:

- **Run it in ccx with a real `claude`:** two sessions, one blocked by the other's edit. The CLI's side is
  [checked](../findings/cli-protocol.md#idle-subscriptions-cli-21330-to-21339-2026-12-08); ccx's reading of the notice
  is tested against the mock only.
- **How long a subscription lasts** is not known. ccx stops counting one after an hour.
- **A closed session sends no notice**, because ccx kills the process. If waiters are often left this way, ccx could
  tell them itself.
- **Whether Claude takes the advice** to subscribe and end its turn is not checked.
- **Measure:** broken-build episodes in `interference.py`, before and after. 7a went in before the two-week measurement
  of steps 2 and 3, so that one now includes it and their effects cannot be told apart.

**7b, only if 7a falls short:** idle does not mean fixed. A session can end its turn with the files still broken, for
example to ask its user something. ccx would then wait for the ledger instead: send the follow-up once the blocking
files are committed or clean, or say that the other session stopped with them still changed. Two sessions waiting on
each other must be detected and both told.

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

9 first (it closes a gap in what is already shipped), then 4. Step 8 only if its count justifies it,
and 5 with X8. Each step has an off switch and logs its runs to `guard\log.jsonl`. Steps 2 and 3 are measured as
described above (6 and 7a are already in).
