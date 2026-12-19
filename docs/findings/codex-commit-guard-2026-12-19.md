# Commit guard on Codex's shell tool (2026-12-19)

How obtained: `codex-cli 0.179.0`, ChatGPT login, model `gpt-6-luna`, three single-turn runs of
`real_codex_commit_of_another_sessions_file_reaches_the_commit_guard` (`crates/ccx-session/tests/real_codex.rs`) in a scratch
repo, with the guard's `%APPDATA%` pointed at a scratch folder. Another session "B" was recorded as having edited `b.rs`.

- The hook group `PreToolUse` with matcher `Bash` and no `if` field, running `& "<exe>" hook guard`, fires on Codex's shell
  tool and gets Claude's payload (`session_id`, `cwd`, `tool_name: Bash`, `tool_input.command`).
- Run 3: the guard's log showed one `commit` entry with outcome `warn` (242 characters, 70 ms) for the Codex session. The
  command named `b.rs`, which the guard warns about instead of refusing (the same rule as for Claude).
- A hook run on a command that is not a git add or commit costs about 4 ms warm (debug build, measured with
  `Measure-Command` over three runs; the first run was 700 ms, antivirus scan).
- Codex's shell here is Windows PowerShell 5.1: `git add b.rs && git commit` failed with "the token '&&' is not a valid
  statement separator" (run 1), so a Codex command uses `;`. The guard's parser handles both.
- The workspace-write sandbox refused to create `.git/index.lock` (run 2 and 3), so no commit happened. The check is the
  guard's own log, not `git log`.
- Not tested: a refusal (deny) on Codex (only a warning was produced), and the failed-build note and build lock, which have
  no Codex event to hang on: the hook list in `codex-hooks-2026-12-18.md` has `postToolUse` but no failed-tool event.
