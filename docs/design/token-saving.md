# Token saving

Open items are in [../roadmap/features.md](../roadmap/features.md#token-saving).

## 1. Rules

- A saving must not cost the model information it would otherwise use. Output quality stays equal or better.
- **Failure bias:** when a rule cannot prove the model already has the information, it does nothing.
- Only supported CLI surfaces: flags, `--settings`, hooks, the control protocol and stream `usage` fields. No API
  calls, no credentials, no skip-permissions.
- Anything that changes what the model sees is visible, reversible, has a test of a case where it must **not** fire,
  and is checked on recorded sessions before it is called a gain.

## 2. Starting context

Every request carries what the session started with, so a smaller start saves on all of them. `lean.rs` builds this into
the inline `--settings`; figures and method are in
[../findings/measurements.md](../findings/measurements.md#starting-context-skill-list-and-connectors-2026-12-08).

- **Short skill list** (`short_skill_list`, on): 12 bundled and claude.ai-synced skills are listed by name only
  (`skillOverrides: name-only`). Claude can still use them and `/name` still works. A skill is on the list only if haiku
  picked it as often without its description, or if it needs desktop-app tools a ccx session does not have. Unknown
  skills keep their descriptions.
- **Must not fire:** for a skill the user's settings mention, for a name the user has a skill or command for, in WSL, or
  when a settings file is not valid JSON or sets its own `skillListingMaxDescChars`.
- **claude.ai connectors** (`claude_connectors`, on): a switch, off by the user's choice only, since it removes tools.
- The ledger gets one `skill_list` line per new session that answers, and Usage shows it under "Saved by ccx".

## 3. Output filter

`ccx-filter` (pure) plus `ccx.exe filter -- <argv>` (`filter_cmd.rs`), which the `filter` part of
[`ccx hook shell`](sessions.md#hooks-around-a-shell-call) puts around a command.

**What is filtered**

| Command | Removed |
|---|---|
| `git status` | hints; the long format is printed as `git status -sb` (`## master...origin/master [ahead 2]`, ` M a.rs`; detached HEAD, unmerged paths and anything unknown stay long); in the short format (`-s`, `--porcelain`), three or more files of one status in one folder fold into `?? dir/: a, b, c` |
| `git add` | line-ending notices (`LF will be replaced by CRLF`); not `-p`, `-i` or `-e` |
| `git log` (default format) | one line per commit with a `2026-12-09` date, 3 body lines, `[+N lines omitted]`, `Co-Authored-By` and `Signed-off-by` trailers |
| `git diff`, `git show` | `index` lines, line-ending notices, the `---`/`+++` lines that repeat the `diff --git` path (and `/dev/null`); context cut to 1 line either side of a change (see below) |
| `cargo build`, `check`, `clippy` | progress lines |
| `cargo test` | passing-test lines and empty test binaries; a fully green run is one line, `ccx: 24 passed (2 suites, 0.01s)`, with no pointer to the full output |
| `dotnet build` | restore lines, the preview-SDK notice, the second copy of each diagnostic |
| `dotnet test` | the above, the runner preamble, passing tests, reflection stack frames, xunit's early `[FAIL]` line |
| `pytest`, `python -m pytest` | dot progress lines and `-v` passing lines |
| `vitest`, `jest`, `npx …`, `npm test`, `pnpm test` | passing (`✓`, `√`) lines |
| all of the above | ANSI codes, `\r` redraws, duplicate lines (`line (×N)`), long middles (every error-like line is kept) |

**Diff context.** Hunks are rewritten with one context line either side of a change instead of git's three, with
the `@@` ranges recomputed and a hunk split where the context between two changes goes (the result equals `git diff -U1`,
except that the function name after `@@` is kept only on the first piece). Every changed line stays, and the full diff
is in the `[full output: …]` file. A diff that has more than 3 context lines on a side (`-U5`), a combined diff and a
hunk that does not add up are left as they are. Context lines are not exempt from being dropped even when they look like
errors; the model can `Read` the file for more.

`cargo` output that has errors or failed tests starts with an exact summary, counted on the raw lines
(`ccx: 2 errors, 1 warning; first error at src/main.rs:42:9`, `ccx: 41 passed, 2 failed (a::b, c::d)`). A clean run
gets no extra line.

Debugger flags (`--pdb`, `--trace`) and watch mode are never wrapped, because a filtered run shows nothing until it ends.

**Chains** (`ccx_filter::chain`). A command joined with `&&`, `||` or `;` is split at the top level (not inside
quotes), and each filterable part is wrapped in place: `cd sub && '<ccx>' filter -- cargo test 2>&1 || '<ccx>' filter
-- git log -n 3`. The shell still runs the chain, so `cd` still applies to later parts, and each part keeps its own exit
code, so `&&` and `||` take the same branches. Each lossy part prints its own `[full output: …]` line and adds its own
ledger line. A trailing `2>&1` is kept. The filter merges both streams anyway. A background `&`, redirections, `$`,
backticks, subshells and newlines leave the whole command alone.

**Pipelines.** One pipe is accepted, only as `<filterable> 2>&1 | head|tail <count>` (`-20`, `-n 20`, `-c 500`, `5`;
no file, no `-f`), and only when the user's allow rules cover `head` / `tail` (`Bash(tail:*)`), because the hook
answers `allow` for the whole line and ccx has not verified that the CLI allows them unprompted. The left side is
wrapped (`'<ccx>' filter -- cargo test 2>&1 | tail -20`), so `tail` counts lines of the filtered output. `2>&1` is
required so stderr was going through the pipe already. Any other pipe (`grep`, `wc`, a second pipe) is left alone,
since filtering first would change what it matches. If the filter drops lines, its `[full output: …]` line can itself
be cut by `head`. Not measured on real calls yet.

Only native programs and `.cmd` shims such as `npm` are wrapped: Git Bash rewrites POSIX-looking arguments when it starts a native exe, so wrapping
its own `grep`, `find` or `ls` would change their arguments.

**Safety**

- Exit codes are preserved exactly. `CCX_RAW=1` passes through. A filter panic falls back to the raw output.
- Raw output is saved to `%APPDATA%\ccx\tee` (newest 100) and named in a `[full output: …]` line whenever anything with
  information was dropped.
- Golden tests over recorded real output in `fixtures/filter/<case>/` (`UPDATE_GOLDEN=1` rewrites them); each also
  checks that no error line is lost.

**Permissions.** The CLI checks permissions against the *rewritten* command, so a plain rewrite would break the user's
allow rules. The hook therefore wraps only what would be allowed anyway, and answers `allow` for exactly that:
read-only git (`status`, `log`, `diff`, `show`, listing-only `branch`; no global options, `--output`, `--ext-diff`,
`--textconv` or unquoted braces and globs), or a command matching one of the user's allow rules with no deny or ask rule
that could match. Deny and ask rules are matched widely (quoting and spacing undone, wrappers such as `timeout` looked
past) and are also read from folders above the working one; a settings file that does not parse stops all rewriting.
Everything else is untouched. So `cargo`, `dotnet` or a test runner without an allow rule, and calls allowed only by "allow for this session",
are not filtered. A chain is rewritten only if **every** part would be allowed anyway: a filterable part as above, or
any other part through an allow rule. That includes `cd`: the real CLI asks even for `cd <subfolder> && git status`
([findings](../findings/cli-protocol.md#chained-bash-commands-and-the-output-filter-cli-21339-2026-12-08)), so a
`cd`-prefixed chain is filtered only with an allow rule such as `Bash(cd:*)`. A deny or ask rule that could match any
part, or the whole line, leaves it alone. So the `allow` never covers a part that would have asked.

**Bulk-output guard** (`bulk_output.rs`, on with `output_filter`, works with or without rtk). Retros found `cat` of
several files and scripts that print a session transcript putting 20-27k characters into the context, in 5 and 3
recent sessions ([findings](../findings/retro-review-2026-12-18.md)). The `bulk` part of
[`ccx hook shell`](sessions.md#hooks-around-a-shell-call) measures the files named on disk and acts when nothing after
the command cuts its output (a pipe into `head`, `tail`, `cut`, `wc`, `grep`, `rg`, `awk`, `sed -n`, `jq` with a
filter or a script, or a redirect):

- **A transcript is refused once:** a `.jsonl` file over 20,000 bytes (a glob of them counts as over) printed whole by
  `cat`, by `jq .`, or by a `python` / `node` script that prints what it reads as it is (`print(line)`, `.read())`). The
  refusal says to search first and read ranges or cap the output, and that running the exact command again goes through.
  It is remembered per session and command (spacing aside), so the same file in another wording is refused once more.
- **A `cat` of files runs, with a note:** when `cat` (also `rtk proxy cat`, after `cd`) of them adds up to more than
  20,000 bytes, the first such call of a session gets a line beside its result on searching first and reading ranges.
  Later ones get nothing.

A heredoc body counts only as the script of the interpreter it feeds, so writing a script to a file is not output.
Sizes it cannot read, and paths with `$` or backticks, mean nothing happens. `CCX_NO_BULK_GUARD=1` bypasses it.

Until 2027-01-02 a big `cat` was refused like a transcript. That added a step and mostly kept nothing out, as when a
session set out to read a small codebase whole ([findings](../findings/bulk-output-cat-2027-01-02.md)). Until
2026-12-24 it also refused ranges, heredocs written to files and scripts that only summarise: 6 of 10 distinct refusals
were wrong ([findings](../findings/retro-audit-2026-12-24.md)).

**Settings.** `output_filter` (on) and `filter_over_rtk` (off). When the global `rtk` hook is installed, ccx leaves
Bash to it. With `filter_over_rtk` on, ccx's filter takes the commands it knows and rtk the others.

**rtk line in the system prompt.** When the global `rtk` hook is installed, new sessions started from ccx get a short
`# rtk` paragraph (`customize::RTK`, through `--append-system-prompt`) telling Claude to write `rtk read`, `rtk ls`,
`rtk git` and `rtk proxy` itself, and to search with the Grep tool. rtk leaves commands that already start with `rtk` alone, so auto mode
checks the command that actually runs instead of one the hook rewrites afterwards, and rtk still saves its tokens. It
is added in every permission mode, so switching to auto mode mid-session needs no restart. Claude may still forget it,
and then the call can be refused, with the calls sent along with it; the paragraph says so since 2026-12-24
([findings](../findings/retro-audit-2026-12-24.md#auto-mode-and-rewriting-hooks)). Terminal `claude` sessions do not get it. Not measured yet.
Until 2027-01-02 it also asked for `rtk grep`. The Grep tool gives the same lines in 41 ms where `rtk grep` takes 329 ms
([figures](../findings/faster-2027-01-02.md#searches)), and nothing in its pattern gets lost.

### Searches beside rtk

`rtk grep`, and a `grep` that the rtk hook turns into one, starts Git's grep from a Windows program. On that way
arguments change:

| In the pattern | What grep gets |
|---|---|
| an apostrophe (before rtk 1.4.0 also a double quote), and no space | no quotes. An odd one also swallows the arguments after it, so grep waits for input until the call's time limit |
| a backslash and a bracket, a brace, `*` or `?`, and no space | no backslashes |
| a start like a path (`/settings`, `</div>`) | `C:/Program Files/Git/settings` |

Claude sees only "Exit code 1", which reads as "no match". Of 37 such searches from real sessions that do have matches,
none came back right ([figures](../findings/faster-2027-01-02.md#searches)).

So while the global `rtk` hook is on, the `search` part of [`ccx hook shell`](sessions.md#hooks-around-a-shell-call)
(`rtk_search.rs`) picks out searches with such an argument, has Git Bash and rtk hand the same arguments to Git's
`printf` in grep's place, and refuses the call if they arrive changed. The refusal names what grep would have got and
what to use: the Grep tool, or `\grep`, which the rtk hook leaves alone. ccx does not correct the command itself,
because auto mode can refuse a rewritten call and those sent with it. Once rtk passes arguments on whole, nothing is
refused any more. A look takes about 0.2 s, a refusal 0.3 s, and any other command is not held up. On 500 past commands
with a search it refused 33, each a real misread. `CCX_NO_SEARCH_GUARD=1` bypasses it.

## 4. Token ledger

`ccx-usage` writes `%APPDATA%\ccx\ledger.jsonl` (rotated past 4 MB): `background` lines for retro and skill eval runs
([token history](features.md#x4-token-history)), `turn` lines from each `result` (input, cache
write, cache read, output, cost, duration; real sessions only), `filter` lines from each `ccx filter` run,
`read_dedup` lines, `skill_list` lines and `terse` lines (bytes of reply text a turn wrote under the terse rules;
subagent text, tool calls and thinking are not counted). New `filter` lines carry the agent and shell session when
available; older or manual runs remain readable without those fields. The Context card shows session tokens, cache hits,
session cost and filter savings over 24 h. A ChatGPT session sees only tagged Codex runs; Claude keeps the all-session
total. Token savings use each filter's bytes-per-token estimate and are labelled estimates. The historical view is X4 in
[features.md](features.md).

## 5. Tips

Rules in `crates/ccx-app/src/tips.rs`, listed in a "Usage tips" card at the top of the context panel, each with a Dismiss that
sticks per rule and subject (`dismissed-tips.json`). While any are waiting, the context chip below the composer carries
a badge with their count (warning-coloured if one is a warning); clicking it opens the panel at the card.

A tip is for user error only. Claude's habits are fixed by ccx (the efficiency guide, read-dedup, the output filter),
and settings picked on purpose are not mistakes.

| Rule | Fires when | Advice |
|---|---|---|
| `long_message` | the draft is over 12K characters | Attach the file or paste the part that matters |
| `context` | context is 80 % full or more | `/compact` or Hand off |
| `cache_cold` | idle 1 h or more with 30K or more context | New session or Hand off (not `/compact`: on a cold cache it re-reads the whole context too) |
| `thanks_only` | the draft is only a thank-you with 50K or more context | Don't send it |
| `bulky_memory` | an instruction file is over 16 KB | Trim it |
| `unused_mcp` | connected MCP servers never used | Disable them |
| `failed_run` | 3 or more tool calls in a row failed | Rewind (the exception: only the user can) |

## 6. Other savings

- **Efficiency guide** (`efficiency.rs`, setting `efficiency`, on): a short system-prompt addition about exit codes,
  cut output, line ranges, batching independent calls, not polling with `sleep`, keeping output small and not retrying
  identical failures. It also limits those savings: read the docs that apply to a task in full and follow them, read
  code before changing it, and finish the whole task: when a roadmap or plan splits the request into a few parts, do every
  part in order in the same turn and never end by asking whether to continue (added after a session built 1 of 4 items
  of an API roadmap and stopped to ask). Only a giant plan may stop early, at a committed stage, so a long context does not
  burn usage. That rule is unmeasured. It also says never to `cat` several whole files at once (retro evidence:
  single calls of 21-27K characters); it is a prompt line, not a hook refusal, because a refusal costs a turn.
  Unmeasured. It is under about 600 cached tokens.
- **Terse replies** (`terse_output`, on): 18 % fewer output tokens across code-fix and analysis prompts, with no drop in a blinded rubric check (21/24 correct with and without). Small sample (3 runs per prompt, one model); see [measurements](../findings/measurements.md). Token history's "Saved by ccx" shows an estimate of the output not written: that 18 % projected onto the `terse` ledger bytes (4 bytes per token). It is a projection, not a measurement of those turns, and is not added to "Kept out of context"; "Total saved" is the two added together, in estimated tokens. Recorded from this version on.
- **Attachment hygiene** (`attach.rs`): images are downscaled only past what the API would shrink itself (2576 px or
  3.75 MP), transparency stays PNG, and an over-size image is re-encoded as JPEG before being refused. Files and `@`
  mentions are sent as paths.
- **Idle exit with `--resume`** costs no extra tokens within the 1-hour cache lifetime.
- **Compiler errors for hot rebuilds** are trimmed to full error diagnostics only (12 errors or 12K characters, with an
  "and N more" line).
- **Read-dedup, cache-cost warnings, handoff and rewind nudges** are X9 in
  [features.md](features.md#x9-cache-and-context-savings).
