# Token saving

Open items are in [../roadmap/features.md](../roadmap/features.md#token-saving).

## 1. Rules

- A saving must not cost the model information it would otherwise use. Output quality stays equal or better.
- **Failure bias:** when a rule cannot prove the model already has the information, it does nothing.
- Only supported CLI surfaces: flags, `--settings`, hooks, the control protocol and stream `usage` fields. No API
  calls, no credentials, no skip-permissions.
- Anything that changes what the model sees is visible, reversible, has a test of a case where it must **not** fire,
  and is checked on recorded sessions before it is called a gain.

## 2. Output filter

`ccx-filter` (pure) plus `ccx.exe filter -- <argv>` and `ccx.exe hook pre-tool` (`filter_cmd.rs`).

**What is filtered**

| Command | Removed |
|---|---|
| `git status` | hints |
| `git log` (default format) | one line per commit, 3 body lines, `[+N lines omitted]` |
| `git diff`, `git show` | `index` lines |
| `cargo build`, `check`, `clippy` | progress lines |
| `cargo test` | passing-test lines and empty test binaries |
| all of the above | ANSI codes, `\r` redraws, duplicate lines (`line (×N)`), long middles (every error-like line is kept) |

`cargo` output that has errors or failed tests starts with an exact summary, counted on the raw lines
(`ccx: 2 errors, 1 warning; first error at src/main.rs:42:9`, `ccx: 41 passed, 2 failed (a::b, c::d)`). A clean run
gets no extra line.

Only native programs are wrapped: Git Bash rewrites POSIX-looking arguments when it starts a native exe, so wrapping
its own `grep`, `find` or `ls` would change their arguments.

**Safety**

- Exit codes are preserved exactly. `CCX_RAW=1` passes through. A filter panic falls back to the raw output.
- Raw output is saved to `%APPDATA%\ccx\tee` (newest 100) and named in a `[full output: …]` line whenever anything with
  information was dropped.
- Golden tests over recorded real output in `fixtures/filter/<case>/` (`UPDATE_GOLDEN=1` rewrites them); each also
  checks that no error line is lost.

**Permissions.** The CLI checks permissions against the *rewritten* command, so a plain rewrite would break the user's
allow rules. The hook therefore wraps only what would be allowed anyway, and answers `allow` for exactly that:
read-only git (`status`, `log`, `diff`, `show`, listing-only `branch`; no global options, `--output`, `--ext-diff` or
`--textconv`), or a command matching one of the user's allow rules with no deny or ask rule that could match.
Everything else is untouched. So `cargo` without an allow rule, and calls allowed only by "allow for this session",
are not filtered.

**Settings.** `output_filter` (on) and `filter_over_rtk` (off). When the global `rtk` hook is installed, ccx leaves
Bash to it, because two rewriting hooks would race.

## 3. Token ledger

`ccx-usage` writes `%APPDATA%\ccx\ledger.jsonl` (rotated past 4 MB): `turn` lines from each `result` (input, cache
write, cache read, output, cost, duration; real sessions only) and `filter` lines from each `ccx filter` run. The
Context card shows session tokens, cache hits, session cost and the filter's savings over 24 h. Savings are
`bytes / 4`, always labelled an estimate. The historical view is X4 in [features.md](features.md).

## 4. Tips

Rules in `crates/ccx-app/src/tips.rs`, shown from the composer-row chip, each with a Dismiss that sticks per rule and
subject (`dismissed-tips.json`).

| Rule | Fires when | Advice |
|---|---|---|
| `failed_run` | 3 or more tool calls in a row failed | Stop and re-plan, or rewind |
| `repeated_reads` | one file read whole 3 or more times | Grep or read a range |
| `big_output` | a non-Read result over 40K characters | Filter or narrow the command |
| `cache_cold` | idle 1 h or more with 30K or more context | New session, Hand off or `/compact` |
| `subagents` | 5 or more sub-agent runs | Work directly for focused tasks |
| `limit_pace` | 5-hour use at 75 % or more on a heavy model or high effort | Smaller model or lower effort |
| `large_context` | 150K or more context, under 80 % of the window | New session, Hand off or `/compact` |
| `thanks_only` | the draft is only a thank-you with 50K or more context | Don't send it |
| `polling` | 3 or more shell calls waiting with `sleep` | Run in the background |
| `fast_mode` | fast mode is on | Turn it off when not waiting |
| `ultracode` | Ultracode is on | Turn it off for routine work |
| `lower_effort` | the effort picker's hint suggests a lower level | Lower the effort |

Also: long message, context at 80 % or more (with "Compact now"), edited files over 1,500 lines, oversized CLAUDE.md,
connected MCP servers never used.

## 5. Other savings

- **Efficiency guide** (`efficiency.rs`, setting `efficiency`, on): a short system-prompt addition about exit codes,
  cut output, line ranges, batching independent calls and not retrying identical failures. It is under about 300
  cached tokens.
- **Terse replies** (`terse_output`, off): opt-in because its quality gate did not show a saving on analysis turns.
- **Attachment hygiene** (`attach.rs`): images are downscaled only past what the API would shrink itself (2576 px or
  3.75 MP), transparency stays PNG, and an over-size image is re-encoded as JPEG before being refused. Files and `@`
  mentions are sent as paths.
- **Idle exit with `--resume`** costs no extra tokens within the 1-hour cache lifetime.
- **Compiler errors for hot rebuilds** are trimmed to full error diagnostics only (12 errors or 12K characters, with an
  "and N more" line).
- **Read-dedup, cache-cost warnings, keep-warm advice, handoff and rewind nudges** are X9 in
  [features.md](features.md#x9-cache-and-context-savings).
