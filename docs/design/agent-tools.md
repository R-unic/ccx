# Agent tools: the test note, `ccx check` and the commit check

Two tools against waiting for tests: ccx tells an agent which failed tests are only flaky, and gives it a command that
tests what its uncommitted files can affect. Cargo projects only. Code: `crates/ccx-check` (the logic),
`ccx-app/src/test_note.rs` and `check_cmd.rs` (the hook and the command). A third, the [commit check](#the-commit-check),
is against work that was asked for and left out.

The gains below come from [trials with prototypes](../findings/agent-tools-2026-12-26.md). The built tools have not been
measured in real sessions; what is left is in [the roadmap](../roadmap/agent-tools.md).

## The test note (A1)

After a failed `cargo test` or `cargo nextest run`, ccx runs the failed tests again, each alone, and adds to the call's
result which are flaky and which are real:

```
[ccx tests] The 2 failed tests were run again, each on its own.
Passed alone, so flaky:
- toy-slow tests::needs_the_flag_free (3rd time in this checkout). No uncommitted change is in `toy-slow` or anything it uses.
Failed again on its own:
- toy-core tests::broken_sum
```

- **When.** `ccx hook test-note` on `PostToolUseFailure` and, as a run piped into `tail` exits 0, on `PostToolUse`, for
  `Bash` and `PowerShell` calls holding "test" (an `if` rule, so other commands start no process). The call waits for
  it: the note arrives with the result. Claude sessions only: Codex has no event for a failed tool.
- **Reading the failures.** From nextest's and cargo test's own output, and as rtk or ccx's output filter cut it down
  (recorded in `fixtures/test-output`). rtk's `cargo test` summary names no package: a test is then named with the file
  it panicked in.
- **Running them again.** In the command's folder, with its `CARGO_TARGET_DIR` and build flags, so nothing is rebuilt.
  nextest: one call, `--test-threads 1`, a filter of exactly those tests. cargo test: one call per test with `--exact`.
- **It does not run** tests again when the command asked for ignored tests (`--ignored`, `--include-ignored`,
  `--run-ignored`: such tests may spend money), when the run was in the background or interrupted, or when more than 15
  failed. Documentation tests are not run again. It stops after 3 minutes, and waits at most 1 minute for the
  [build lock](sessions.md#build-lock), which it holds while testing.
- **Facts only.** The note gives no orders: in the trials an order inside tool output was distrusted or followed too
  literally. What the facts mean is one short paragraph in Claude's system prompt: a test that fails in the full run and
  passes alone is flaky, not failing work.
- **A race the change brought in also passes alone.** So for a flaky test the note says whether its package, or one it
  uses, has uncommitted changes.
- **Memory.** How often each test has failed in a full run and passed alone, per checkout, in `%APPDATA%\ccx\check`.

Off: Settings > Code, "Check failed tests again" (`test_note`), or `CCX_NO_TEST_NOTE` in a session's environment. Each
run is a `test_note` row in the guard's log (`guard\log.jsonl`): `pass` (nothing failed), `noted`, `none` (the rerun
said nothing), `busy` (no lock) or `many`.

## `ccx check` (A2)

`ccx check [--all]` tests what the uncommitted files can affect, prints only real failures, and answers at once when no
file has changed since it last passed.

- **Which files.** Staged, unstaged and untracked ones, without those only other sessions have edited since their last
  commit (the [conflict guard](sessions.md#conflict-guard)'s record). A file on nobody's record counts.
- **Which packages.** Those holding such a file and every package that depends on them. A file outside every package
  (a lock file, a fixture, `.cargo`) means all of them; a Markdown file outside every package means none.
- **What cargo cannot show** is set per project:

  ```toml
  [workspace.metadata.ccx.check]
  always = ["wiki"]                          # read other crates' files: tested whatever changed
  used-by = { mock-claude = ["ccx-app"] }    # ccx-app's tests run this program: build it, and test ccx-app
  ```

- **The run.** nextest when installed, else cargo test. nextest builds the whole workspace, as a full run does, so the
  two share their build, and filters which tests run.
- **Failures.** The failed tests are run again alone, as above. Flaky ones are named in one line; real ones are printed
  with the panic message and the source around it (the first 8). A failed build prints its errors, and keeps the whole
  output in `check\last.txt` when that is cut.
- **Exit code.** 0 passed (also when every failure was flaky), 1 failed, 2 it could not check (not a cargo project).
- **A green result** is remembered for the exact working files (git's tree of them, built in an index of its own) and
  the packages tested.
- **It counts as a build** for the [build lock](sessions.md#build-lock) and the failed-build line.

**Getting it used.** An agent runs the command its project names, so a `ccx check` only described in the system prompt
was not used in the trial. Settings > Code > "ccx check" > **Copy rule** copies a line for the project's `CLAUDE.md` or
`AGENTS.md`; ccx never writes it there. ccx adds the folder of `ccx.exe` to the end of each session's `PATH`, so the
line works in Claude's and ChatGPT's shells. In PowerShell it is `ccx check | Out-String`. ChatGPT gets the flaky-test
verdicts this way.

Off: Settings > Code, "ccx check" (`ccx_check`): the command then runs every test. Each run is a `check` row in the
guard's log: `passed`, `flaky`, `failed`, `cached`, `nothing` or `unsupported`.

**Limits.** A passing run is remembered by what git sees, so a change to an ignored file or to the environment goes
unnoticed; `--all` runs every test, remembered or not. A test that reads another package's files needs `always`.

## The commit check

Off by default (`commit_check`; Settings > Code, "Check commits against the request"). After a turn that committed,
one short run compares what was asked, and what the commit messages claim, with the diffs, and speaks up only if
something is not there. Code: `ccx-workflow/src/claims.rs` (the run and the record), `ccx-app/src/chat/commit_check.rs`.
Built 2026-12-29 from the [trial](../findings/agent-tools-2026-12-26.md#does-a-commit-do-what-it-says): a Haiku helper
flagged 6 of 41 shipped commits, 4 rightly, at about $0.001 a call. The built check has not run with a real model.

- **Which commits.** Those the turn's `git commit` calls printed (`[branch abc1234] subject`, or rtk's `ok abc1234`);
  a quiet commit (`-q`) is not seen. A resumed session's history is not checked.
- **What it reads.** The person's last message, with earlier ones while it is too short to say what was asked, and each
  commit's message, file list and diff (60,000 characters in all). Messages ccx sent are left out.
- **The run.** The session's own agent, tool-less and with no saved session: `claude -p` on `commit_check_model`
  (`haiku`, high effort, capped at $0.10, on the retros' account and under their weekly cap), or `codex exec` for a
  ChatGPT session. It answers with a list of at most 5 missing things, and is told not to report bugs, style, or
  anything the request leaves open. Request and diff are data to it, and its answer is only text.
- **What happens.** Nothing when nothing is missing. **Show:** a card above the composer lists the gaps, with **Send to
  Claude** and **Not a gap**. **Send back:** the message is sent by itself, once, if nothing has happened since (no new
  message, nothing queued or half typed). The turn that answers is not checked again.
- **Record.** `%APPDATA%\ccx\claims.jsonl`: each check with its commits, the session's model, what it found and its
  cost, then whether it was sent, followed by a commit, or marked not a gap.
- **What it is worth.** The Self-improvement view's **Commit check** panel counts those, and warns once at least 10
  flags have been answered and 6 in 10 led to nothing.
- **Learning from it.** A sent gap that a commit then filled is [retro evidence](automation.md#w6-self-improvement-loop)
  ("asked for and left out of a commit"), found in saved history by the `[ccx check]` message. A disputed one is not.

Claude and ChatGPT sessions alike; workflow runs are not checked. A commit left out on purpose for a later turn can be
flagged: **Not a gap** records that.
