# Token saving and built-in RTK (plan)

Status: **partly built.** Built so far: attachment hygiene (image downscale to the API's own full-detail limits),
idle-exit with `--resume`, trimmed compiler errors for hot rebuilds, the output filter R1-R3 for git and cargo
(section 2.6) and the token ledger with its Context-card rows (section 3, "As built"). These were audited on 2026-12-05 (section 8). Slots in after M3 (needs the permission path and tool cards). Items marked
*(verify)* need a recorded fixture before we rely on them (see hard rule 3 in `00-milestones.md`).

## 1. Goal and constraints

**Headline goal (owner, 2026-12-05): using Claude through ccx should make a noticeable difference in throughput,
efficiency, quality and usage saved compared with plain Claude Code.** Every feature here is judged by whether the owner
can feel or measure that difference; prefer changes that remove whole wasted turns (a misread exit code, a re-read after
an off-by-one line range, a retry of an identical failing call) over shaving bytes.

Built toward it so far: the efficiency guidance appended to the system prompt (`crates/ccx-app/src/efficiency.rs`, on by
default, Settings > Efficiency guidance), and tips in the composer row (`tips.rs`: long message, context ≥ 80 %,
edited files over 1,500 lines, CLAUDE.md / AGENTS.md over 16 KB). The hook-based output filters of section 2 are the
next step for the "missing or misleading output" class of stumbles.

Cut the tokens `claude` spends per task without hiding information the model needs, and make the savings visible.
We only use supported CLI surfaces: flags, `--settings`, hooks, the control protocol and the stream-json `usage`
fields. No API calls, no touching credentials (hard rule 2), no skip-permissions (rule 5).

Where the tokens actually go (to confirm with the ledger in section 3, not assumed):
tool output (Bash especially), re-sent context every turn, tool/MCP schemas, CLAUDE.md and memory files, images,
and cache misses after a pause.

## 2. Built-in RTK

The user's machine already uses the external `rtk` through a global Bash hook. ccx gets the same idea natively, so it
works without installing anything and so ccx can measure it.

### 2.1 How a rewrite reaches the model

Two interception points, in order of preference:

1. **PreToolUse hook injected with `--settings '<json>'`** at spawn. The hook command is `ccx.exe hook pre-tool`
   (the app binary doubles as the hook and filter runner, no second install). It reads the tool call from stdin and
   returns an `updatedInput` that rewrites the Bash `command` to `ccx.exe filter -- <original>`. This also covers
   calls that never prompt (allow rules, accept-edits mode). *(verify: exact hook stdin/stdout JSON, whether
   `--settings` hooks merge with the user's global hooks or replace them.)*
2. **Fallback in `can_use_tool`**: we already answer `behavior:"allow"` with `updatedInput`
   (`ccx-proto/src/out.rs`). Rewrite there when the call prompts. Misses auto-allowed calls, so it is a fallback only.

Output replacement after the fact is not assumed to exist. The rewrite-the-command route is the one we build.

### 2.2 Crate layout

- `ccx-filter` (new, pure, no UI): `classify(cmd) -> Option<FilterId>`, `filter(id, raw: &[u8], exit) -> Filtered`.
  Golden-file tests over `fixtures/filter/<tool>/{raw,expected}`.
- `ccx-app` gains `ccx filter` and `ccx hook pre-tool` subcommands (no window, `CREATE_NO_WINDOW`-safe).
- Ledger written to `%APPDATA%\ccx\ledger.jsonl` (section 3).

### 2.3 Filter runner behaviour

`ccx filter -- <cmd>` runs the original command through the same shell the Bash tool uses, streams the child, and:

1. Preserves the exit code exactly. Stderr is merged in the order produced.
2. Applies the matched filter, else the **generic filter**: strip ANSI and progress bars (`\r` redraws), collapse
   consecutive duplicate lines (`line ×N`), cap at a head and tail window with an `… N lines elided …` marker.
3. **Tee for safety.** The raw output goes to `%APPDATA%\ccx\tee\<id>.txt` and the filtered output ends with
   `[full output: <path>]` whenever anything was dropped. Nothing is ever unrecoverable by the model.
4. **Failure bias.** On non-zero exit, keep every line that looks like an error or warning plus surrounding context,
   and prefer a looser filter over a tighter one. Never drop the last N lines.

First filter set (highest volume in typical sessions): `git status|log|diff|show|branch`, `cargo build|check|test|clippy`,
`ls`/`tree`/`find`, `grep`/`rg`, `npm|pnpm` install and run, test runners (jest, vitest, pytest, `dotnet test`),
`docker ps|logs`, `curl` with JSON, plus the generic fallback. Port behaviour by observing `rtk` output on recorded
real command output, not from memory.

### 2.4 Rewrite rules (what we do not touch)

- Skip: interactive or TTY commands, `run_in_background`, heredocs, commands already prefixed with `ccx` or `rtk`
  (avoids double wrapping with the user's global hook), and anything the user marked raw.
- Pipelines and `&&` chains: v1 wraps only when the whole line is a single simple command. v2 wraps per segment
  after a parser pass. Redirections to files are left alone.
- Escape hatches: `CCX_RAW=1 <cmd>`, a per-session toggle, and a per-command allow/deny list in settings.
- Coexistence with the global `rtk` hook: detect it in `~/.claude/settings.json` (read-only, no secrets there)
  and either defer to it or take over, chosen in settings. Default: ccx handles it, and the badge shows who.

### 2.5 Phases

| Phase | Deliverable | Done when |
|---|---|---|
| R0 | Detect external `rtk`, show `rtk gain` numbers in the UI | works with no hook of ours |
| R1 | `ccx-filter` with generic filter + git and cargo filters, golden tests | `cargo test` green, raw vs filtered byte counts reported |
| R2 | Hook plumbing via `--settings`, verified against real `claude` with a fixture and the mock | rewrite visible on a tiny haiku run; exit codes preserved |
| R3 | Remaining filters, tee, escape hatches, coexistence setting | no unrecoverable output; opt-out works per session |
| R4 | Per-segment pipelines, user TOML filters (like rtk's trusted project filters) | optional |

### 2.6 As built (2026-12-05)

- `crates/ccx-filter` (pure): `wrap_target`, `classify`, `filter`, and `perm` (when wrapping is allowed). Filters:
  `git status` (hints out), `git log` default format (one line per commit, 3 body lines, `[+N lines omitted]`),
  `git diff` / `show` (`index` lines out), `cargo build|check|clippy` (progress lines out), `cargo test` (passing-test
  lines and empty test binaries out), and the generic pass on all of them (ANSI, `\r` redraws, `line (×N)`, head and
  tail window with every error-like line of the middle kept, doubled on failure). Golden tests over recorded real output
  in `fixtures/filter/<case>/{cmd,raw,expected}.txt` (`UPDATE_GOLDEN=1` rewrites); each also checks no error line is lost.
- Only **native** programs are wrapped (git, cargo): Git Bash rewrites POSIX-looking arguments when it starts a native
  exe, so wrapping its own `grep` / `find` / `ls` in `ccx.exe` would change their arguments.
- `ccx.exe filter -- <argv>` and `ccx.exe hook pre-tool` (`crates/ccx-app/src/filter_cmd.rs`), dispatched before any
  GUI setup. Exit codes preserved (checked: 0, 1, 127 for a missing program); `CCX_RAW=1` passes through; raw output
  teed to `%APPDATA%\ccx\tee` (newest 100 kept) and named in a `[full output: <path>]` line when anything with
  information was dropped; a filter panic falls back to the raw output.
- Hook injected through the one inline `--settings` object (merged with `ultracode`). **Verified with real haiku runs:**
  the CLI checks permissions against the *rewritten* command, so a plain rewrite made `Bash(git log:*)` stop matching
  and blocked a call that read-only git otherwise runs unprompted. Owner's decision: the hook wraps only what would
  be allowed anyway and answers `allow` for exactly that: read-only git (`status`, `log`, `diff`, `show`, listing-only
  `branch`; no global options, no `--output` / `--ext-diff` / `--textconv`), or a command one of the user's allow rules
  (managed, user, project, local settings) matches with no deny or ask rule that could match. Everything else is left
  untouched, so permissions are as without ccx. Not filtered as a result: cargo without an allow rule, and calls allowed
  only by an "allow for this session" answer (not in any file).
- Settings: `output_filter` (default on) and `filter_over_rtk` (default off). With the global `rtk` hook present in
  `~/.claude/settings.json`, ccx leaves Bash to rtk unless `filter_over_rtk` is set (two rewriting hooks would race).
  No Settings page toggle yet (settings.json only).

**Summary line (Q2.1, 2026-12-06).** `cargo build|check|clippy` output starts with `ccx: 2 errors, 1 warning; first error
at src/main.rs:42:9` when there is an error (or warnings in output over 40 lines), and `cargo test` with
`ccx: 41 passed, 2 failed (a::b, c::d)` when a test failed. Counted on the raw lines before anything is dropped, so the
figures are exact; a clean run gets no extra line. Golden fixtures changed by that one line only.

## 3. The token ledger

**Decision (owner): filters first.** The ledger follows the filters. R1 only needs a minimal ledger line per
filter run (raw bytes, filtered bytes, filter id) so savings are still countable; the full usage-based meter below
lands after R3.

- Source: `usage` on `message_start`/`result` in the stream (`input_tokens`, `output_tokens`,
  `cache_creation_input_tokens`, `cache_read_input_tokens`) and `total_cost_usd`. No extra calls.
- Per turn and per session: tokens by category, cache hit rate, cost. Context fill vs the model window.
- Filter ledger: raw bytes, filtered bytes, estimated tokens saved (bytes/4, always labelled *estimate*), per filter.
- UI: small meter in the composer area (context %, cache hit %, session cost) and a "savings" popover.
- Uses only data the CLI already emits, so it needs no credentials.

**As built (2026-12-05).** `crates/ccx-usage`: `TurnUsage` (input, cache write, cache read, output, cost, duration
from each `result`; per turn, not cumulative, checked on the recorded fixtures), `SessionLedger` (totals, cache hit
rate), `FilterRun` / `FilterSummary` (savings, `bytes / 4` estimate). One file, `%APPDATA%\ccx\ledger.jsonl`, rotated
to `ledger.1.jsonl` past 4 MB: `kind:"turn"` lines from the session reader thread (real sessions only, never mock or
tests) and `kind:"filter"` lines from each `ccx filter` run. The Context card shows session tokens, cache hits, session
cost (exact) and the filter's savings over the last 24 h (labelled as an estimate), plus the filter state (on, off, left
to rtk). Not built yet: the composer meter and savings popover, per-tool breakdown (3b A), limit share (3b B), and the
rules engine moving from `tips.rs` onto the ledger (3b C).

## 3b. Usage breakdown, limit share and suggestions

Builds on the ledger. Three user-facing pieces.

**A. Where usage went.** Per turn and per session, a breakdown by category: new input, cache reads, cache writes,
output, and (from our own tool-result sizes) tool output by tool (Bash, Read, Grep, MCP server X, subagents). Shown in
the context panel's Context section and in a "Usage" popover opened from the composer ring. Categories come from
the stream `usage` fields plus our tool-result byte counts; tool-result token figures are estimates and labelled so.

**B. Share of limits spent.** "This turn used about 2% of your 5-hour limit and 0.4% of the week; this session 9% / 1.8%."
- Data: `rate_limit_event` in the stream and `cswap list --json` (`usage.fiveHour.pct`, `usage.sevenDay.pct`,
  `usageAgeSeconds`), both already verified as free sources. Never `--token-status`, never credentials.
- Method: snapshot the percentages before and after a turn, attribute the delta to that turn, sum for the session.
  Limits are per account, so other sessions, apps and devices also move them. Show it as "account moved by X%
  during this turn" and, when ccx knows no other ccx session ran concurrently, "this turn used about X%".
- Honest precision: the percentage may be coarse and stale (`usageAgeSeconds`, 429s). Show a range or "<1%" when the
  resolution is too low, and never present a stale delta as exact. Where possible convert via our token ledger: if a
  session used T tokens and moved the window by P%, keep a rolling estimate of tokens-per-percent to project the
  share of short turns. *(verify: update frequency and resolution of both sources, and whether `rate_limit_event`
  carries utilisation or only status.)*
- Windows: the two limit windows are the **5-hour** and the **7-day** one (the owner's "daily" means the 5-hour
  window). No calendar-day figure is computed.
- Account-aware: figures are keyed by account (from `cswap status --json`), so an auto-switch (M5) does not mix them.

**C. Suggestions to reduce usage.** A rule engine over the ledger that explains cost and offers one concrete action.
Each suggestion carries evidence ("Bash output was 41% of this session's input"), an estimated saving, a one-click
action where one exists, and dismiss / snooze. They appear as a quiet inline hint under the composer or in the Usage
popover, never as a modal and never repeated after dismissal.

| Signal in the ledger | Suggestion | Action |
|---|---|---|
| Large unfiltered tool output | Turn on output filtering for this command class | Enable RTK filter / open filter settings |
| Context above threshold, no recent compact | Compact now (cheaper turns afterwards) | Run compact |
| Resume after cache TTL on a big context | Next message re-reads the whole history at full price | Compact first, or keep session warm |
| Many MCP tools loaded but few used | Disable unused servers for this session | Open tool toggles |
| Heavy model or high effort on short, simple turns | Use a smaller model or lower effort for this kind of task | Switch model/effort |
| Same file read in full repeatedly | Ask for ranged reads or search first | Add read-hint preset |
| Instruction files large | Trim or split CLAUDE.md / memory | Open instruction audit |
| Large images or pasted text | Downscale or attach as file | Resize / convert |
| Subagent runs dominate | Narrow the task or avoid fan-out | Info only |
| Long runs of failed tool calls | Interrupt and re-plan | Info only |

**As built (2026-12-05), first rules without the ledger.** Six rules in `crates/ccx-app/src/tips.rs`, shown through the
composer-row tips chip (hover: all tips; click: a list with **Dismiss** per tip). Each tip has a key (rule + subject),
so a dismissed one stays gone (`%APPDATA%\ccx\dismissed-tips.json`, last 500 keys) and the rule can still fire for
something new.

| Rule | Fires when | Says |
|---|---|---|
| `failed_run` | the last ≥ 3 tool calls all failed | stop (Esc) and re-plan; retrying a failing approach spends usage |
| `repeated_reads` | one file read *whole* (no offset/limit) ≥ 3 times | grep it or read only the needed lines; tokens re-read so far |
| `big_output` | a non-Read tool result > 40K chars (~10K tokens) | filter the output (grep/head/--quiet/rtk) or narrow the query |
| `cache_cold` | idle ≥ 1 h (the measured cache TTL) with ≥ 30K context tokens | next message re-reads N tokens at full price; new session or /compact |
| `subagents` | ≥ 5 Task/Agent runs this session | each sub-agent rebuilds context; work directly for focused tasks |
| `limit_pace` | 5-hour use ≥ 75 %, reset > 1 h away, on Opus/Fable or high+ effort | a smaller model or lower effort stretches the window |

Tool-based rules are recomputed when the transcript grows, not every frame. MCP trimming is partly built (a tip suggests disabling connected servers that were never used; no automatic trimming). Not built from the table above: model choice from turn shape, image/paste hygiene and filter suggestions (they need the ledger or R1).

Rules live in `ccx-usage` (new pure crate) as small functions `fn(&SessionLedger) -> Option<Suggestion>` with unit
tests over recorded ledgers, so they can be added and tuned without touching UI. Thresholds are settings with sane
defaults, and the whole feature can be switched off. Everything is computed locally; nothing leaves the machine.

Acceptance: breakdown totals match the CLI's own `usage` numbers per turn; the limit-share figure is shown with its
age and precision and is hidden when data is stale beyond a set limit; each rule has a test that fires and a test
that stays quiet; no suggestion appears twice after dismiss.

## 4. Other token-saving features

Ordered by value over effort.

1. **Context meter + compact controls.** One-click `/compact` with optional focus text, a warning at a configurable
   threshold, and `--autocompact` exposed as a setting. *(verify: how `/compact` is triggered over stream-json.)*
2. **Cache-aware idle policy.** The architecture's idle-exit plus `--resume` is cheap on RAM but a resumed session
   after the prompt-cache TTL pays full input price for the whole history. Show "cache cold" state, make the idle
   timeout configurable, and warn before a respawn on a very large context. Keep this tradeoff visible, since it can
   cost more tokens than it saves memory. *(verify: TTL and whether a resumed process re-reads from cache.)*
3. **Tool and MCP trimming.** Every enabled tool and MCP server adds schema tokens to every turn. Read the tool list
   from the `init` message, show an estimated cost per server, and let the user toggle servers and built-in tools per
   session (`--tools`, `--disallowedTools`, `--mcp-config`). Subagent-heavy tools off by default for small tasks.
4. **Per-turn model and effort.** Quick picker for model and `--effort`, with a "small task" preset (haiku, low effort).
   *(verify: `set_model` control request, already on the unverified list.)*
5. **Instruction-file audit.** Scan CLAUDE.md, imported files and memory for the session's cwd (read-only), show
   token estimates per file, flag the largest, and flag duplicated or stale blocks. No edits without the user.
6. **Attachment hygiene.** Downscale images to a sane max edge before sending, convert pasted huge text into a file
   reference instead of inline, and show the estimated token cost before send.
7. **Read-side nudges.** For repeated full-file reads, offer a hint (system prompt addition via
   `--append-system-prompt`: prefer Grep/ranged Read) as an opt-in preset. Measured by the ledger before we keep it.
8. **Budget guard.** Optional `--max-budget-usd` per session with a visible remaining-budget bar.

## 5. Suggested placement

- **M2/M3 (cheap, no new risk):** R0 (show external `rtk gain`) and `ccx-filter` with R1 can start as soon as the
  workspace builds, since the crate is pure and UI-free.
- **New milestone "M3b: token savings"** after M3, in this order: R1, R2 (hook, needs the permission path), R3,
  then the usage ledger and meter, then the limit-share figures and suggestions engine (3b), then MCP/tool toggles
  and compact controls. The M2.5 context panel and composer ring (see `04-ui-pass.md`) are the places this surfaces.
- **M4/M6:** cache-aware idle policy lands with the idle-exit work; instruction-file audit and attachment hygiene
  can follow in M6.

Acceptance for M3b: filtered vs raw byte counts per filter on recorded real output, zero lost errors in golden tests,
exit codes preserved, a real haiku run showing the rewritten command, and the ledger matching the CLI's own `usage`
numbers.

## 6. Open questions for the owner

1. Should ccx's hook take over from the existing global `rtk` hook by default, or defer to it when present?
2. Is estimated-token accounting (bytes/4) good enough, or do you want exact counts from the stream only?
3. ~~Priority~~ Decided: filters first.

## 7. Risks

- Hook protocol and `--settings` merge semantics are unverified, and a wrong assumption silently disables filtering.
  Mitigation: R2 starts with a fixture and a self-test that confirms a rewrite happened.
- Over-filtering hides a signal the model needs. Mitigation: tee file, failure bias, golden tests of failing runs.
- Quoting bugs on Windows (Git Bash vs PowerShell, paths with spaces such as the user profile). Mitigation: pass the
  original command base64 or via an argument array to `ccx filter` rather than re-quoting a string.
- Double wrapping with the user's global `rtk` hook (2.4).

## 8. Audit of what is built (2026-12-05)

Rule: a saving must not cost the model information it would otherwise use. Findings and fixes:

| Feature | Finding | Fix |
|---|---|---|
| Image downscale (`attach.rs`) | Capped at 1568 px, the limit of older models. Current models read up to 2576 px / 3.75 MP, so large screenshots lost up to ~40% of their resolution (small text). The comment claiming the API downscales anyway was outdated. | Cap at exactly 2576 px / 3.75 MP: only what the API would shrink itself. Costs more image tokens on big images (up to ~4.8K vs ~1.6K), which is the price of the detail. |
| Image downscale, transparency | Non-PNG images with alpha (WebP/GIF) were flattened to JPEG via `to_rgb8()`: transparent areas became black, hiding dark content. | Images with alpha stay PNG. |
| Image byte cap | A large lossless screenshot over 5 MB was refused outright (more likely with the higher cap). | Re-encode as JPEG 92 at full resolution before refusing. |
| Hot-rebuild errors (`hot.rs`) | `--message-format short` dropped span labels ("expected `u32`, found `&str`") and `help:` lines, so a fix could need extra rounds, which costs more than it saves. The overflow marker was mojibake. | Human format; keep full *error* diagnostics, drop warnings and progress lines; cap 12 errors / 12K chars with an explicit "and N more" line. |
| Idle-exit + `--resume` | Feared to force a full cache rewrite. Measured: a resumed process reads the warm 1-hour cache (01-findings, 2026-12-05). | None needed. |
| File attachments, `@` mentions | Sent as paths, so Claude reads them with its own tools (ranged reads possible). | None needed. |
