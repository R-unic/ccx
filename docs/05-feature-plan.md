# Feature plan: X0 to X10 (post-M3 additions)

Status (re-audited against the code 2026-12-06): **X0 to X8 and X10 are largely built (some in a different shape), X9 partly.** The table lists what exists and what does not; anything in neither column is not built. The detailed sections that follow are the original designs and have not been rewritten.

| ID | Built | Not built |
|---|---|---|
| X0 | Live theming by a different design: `%APPDATA%\ccx\theme.json`, watched, palette derived from `accent`, contrast floors enforced, 8 presets, Appearance page, and a short system-prompt paragraph telling Claude how to edit it (`theme_file.rs`, `customize.rs`). **Added 2026-12-06:** undo history of every theme change (last 50, `theme_store.rs`), saved themes folder with apply and delete, a notice when the file changes under you, and a `settings.json` watcher that applies hand or Claude edits live (echo of our own save recognised, broken JSON refused). **Built since:** `ui_font`, `code_font`, `density` (compact, normal, roomy), `corner_radius` (percent of default) and `animations` in `settings.json` and Settings > Appearance, applied live (hand or Claude edits too). No MCP tool, by choice (schema tokens every turn). **Finished later 2026-12-06:** the per-key write guard, as a denylist because the file is the only channel: a live edit to `env`, `mode`, `auto`, `auto_retro`, `rc_new_session`, `rc_prefix`, `commit_trailer` or `discord_app_id` is refused, the file is rewritten without it, and a notice names the keys (`settings::refuse_gated`; edit those with ccx closed or in Settings). | `ThemeSpec`/`resolve` as designed, `ccx mcp-settings` and the Ask/Allow/Off policy (they only exist with the MCP tools, dropped by choice) |
| X1 | Message queue (as W1 in `07`, with persisted drafts). **Finished later 2026-12-06:** prompt library (`prompts.rs`: markdown files in `%APPDATA%\ccx\prompts` with `name`, `description`, `tags`, `scope: env:<path>`, `heavy` front matter), listed first in the `/` menu with a star and its description, Ctrl+Shift+P opens that menu, `{{branch}}` `{{env}}` `{{clipboard}}` `{{git_status}}` `{{git_diff}}` filled in (diff capped at 12 KB), any other `{{name}}` left in the message box and named in a notice, `---` lines (not inside code fences) split a prompt into steps: the first goes in the message box, the rest join the queue, "Save message box as prompt", "Open folder" and "Export as a Claude command" (never overwrites) in Settings > Code | A fill-in form for custom variables (they are edited in place instead), `{{selection}}`, `{{file}}`; **Built since:** a prompt marked `heavy` counts as a heavy send for X8's pre-flight while it sits in the message box. (Up-arrow prompt history and the sidebar draft marker are built, see `07`.) |
| X2 | Worktree toggle chip (`claude --worktree`); worktree sessions recognised in the history list. **Added 2026-12-06:** `ccx-git` (porcelain v2 parser, runner, commit, worktree list/remove), branch chip in the header, Git card in the context panel (dirty files with staged/unstaged codes, marker and select for Claude's edits, refresh on `.git/HEAD` or `index` change and after each turn), commit with an explicit confirmation showing the exact commands (never `--no-verify`), worktree Merge and Remove that refuse on uncommitted or unmerged work, with an explicit \"Remove anyway\". **Finished later 2026-12-06:** push (\"Publish branch\" runs `git push -u origin <branch>` when there is no upstream, otherwise a plain `git push`; its own confirmation shows the command; never forced), the `commit_trailer` setting (one trailer line such as `Co-Authored-By`, empty by default, shown in the commit confirmation), and \"Draft with Claude\" (`ccx_git::draft`: one `claude -p` run on haiku, no tools, no saved session, fed the selected files' diff capped at 12 KB; the result is shown for editing and nothing is committed by it) | git-object checkpoints (X2d, optional by design) |
| X3 | **Added 2026-12-06:** `ccx-index` (SQLite FTS5 at `%APPDATA%\ccx\index.db`, incremental by byte offset, half-written lines wait), query language (`tool: file: env: role: kind: session: after: before:` and quoted phrases), Ctrl+Shift+F overlay, open and jump (best-effort match on what is loaded), \"sessions that edited this file\" from the Outputs list, \"Index tool results\" setting, rebuild button. Measured on 3.7 GB in 1,618 files: first build 91 s in the background, text queries 2 to 30 ms, filter-only 0.5 ms, no-change update 0.17 s. Older file-scan search in `ccx-history` still exists | Jump is still matched by content, not uuid. **Finished later 2026-12-06:** a hit older than the 800 loaded entries makes ccx load the whole session and match again; results are grouped by session (best session first, a header with the match count); Pause and Resume for the index build in Settings > Usage (finished files are kept; a paused build is not restarted by turn ends or by opening search) | exact uuid jump (history entries carry no uuid) |
| X4 | Live ledger and Usage page rows (`03` section 3); plan-usage bars. **Added 2026-12-06:** token history overlay (Ctrl+Shift+U, Settings > Usage): tokens per day stacked by category (cache reads hideable), totals and cache hit rate, by model, environment and session, the 10 heaviest API messages (click opens the session), backfilled from history through the X3 indexer, one row per API message id | Credits strip is an honest empty state: the history has no cost and ccx cannot yet tell a credit-billed turn from plan usage, so no dollars anywhere; price table; account breakdown (needs X8); window share per turn |
| X5 | `ccx-config` (safe JSON writer: key order and unknown keys kept, timestamped backup in `%APPDATA%\ccxackups`, atomic rename, refuses a file that does not parse). **Added 2026-12-06:** rule syntax check, rule list across user, project and local scope, deny > ask > allow decision with an approximate matcher (Bash prefixes and wildcards, compound commands, path globs, `WebFetch(domain:)`, MCP), shadowed and redundant rule badges, hygiene warnings (bare `Bash`, wildcard on `rm` / `git push` / `curl`, `curl \| sh`), Settings > Permissions with add, delete, move to local or project, and \"Test a call\"; user-scope writes need a second click; \"Always allow in this project\" on the permission card writes the narrowest exact rule to `settings.local.json`, with the covered scope shown. The retro inbox still writes through its own path (`ccx-workflow::inbox`) | Fired-rule log, matcher fixtures checked against the real CLI (so it is labelled approximate), the opt-in CLI run that proves a written rule is honoured. **Built since:** \"unused for 30 days\" marker (from the X3 per-call records), editing a rule in place, move into user scope, recent-calls rule attribution |
| X6 | Plugins page (read-only, from `system/init`). **Added 2026-12-06 (X6a):** Settings > Extensions, read-only inventory from disk: CLAUDE.md files (user, project, local) with `@import` resolution, broken imports, size and token estimate, repeated lines across files; skills with front-matter checks and listing cost; hooks from the three settings files grouped by event and matcher; project `.mcp.json` servers with env and header values never read out and arguments only counted; total always-loaded token estimate. `~/.claude.json` is never opened | Per-session MCP toggles; inventory vs `claude`'s own report check. **Built since (X6b):** CLAUDE.md edit pane, skill template, hook editor with dry run, MCP add, remove and list through `claude mcp`, "Apply and restart session"; a tip suggests disabling connected MCP servers that were never used |
| X7 | Fork and rewind (M3). **Added 2026-12-06:** Branches card in the context panel (shown once a split exists): tree rebuilt from `uuid`/`parentUuid` in the history files plus ccx's own fork records (`State.forks`), copies of a parent's lines merged, current path highlighted, branch points marked, long linear runs collapsed, click a turn to continue from it in a forked session (confirmation; conversation only, files untouched). `ccx-history::branches` has the tree builder, tested on synthetic histories including a cross-file fork | **Finished later 2026-12-06:** full-size Branches page (\"Open full view\" on the card): pick a branch, Continue from here (same confirmation), Rename (names the whole session, `State.names`), Compare with another branch (where they split, each side's own prompts, each tip's last answer, and the files that ended up different between the two sessions' snapshot stores), and Restore files (the picked branch's session snapshot: count of differing files, the list with write or skip, a confirmation, changed-by-something-else files skipped and named). `ccx-checkpoint::plan_final`, `ccx-history::{Tree::diverge, tip, path_to, assistant_text}` | File state is per session, not per turn (turns carry no snapshot anchor); branches inside one session share one file history, so compare shows no file difference for them; X2d git objects |
| X8 | Accounts card, usage-limit modal with auto-continue (M5). **Added 2026-12-06:** sessions tagged with the account **number** (`State.accounts`, a list, never the email) and shown in the session list; non-blocking pre-flight banner for heavy prompts (4000+ characters, 3+ attachments or 3+ queued) over 70% or by forecast, with Switch (the usual confirmation, now stating how many live sessions restart); per-folder preferred account asked once at session start (`State.preferred_account`; no UI to set it yet) | **Built since:** "Queue until reset" (holds the message, sends it once) and "Use a smaller model" banner options; a control in the Accounts view sets the folder's preferred account |
| X9 | **X9.1** read-dedup hook (`read_dedup.rs`; measured at about 0.6% of Read tokens, kept on). **X9.3** as advice only (tip with the maths, tested guard, no pings). **X9.4** handoff seed and "Hand off" button. **X9.2** as advice only: the model picker warns what a switch costs, plus the `cache_cold` tip. **X9.6** as advice only: the failed-call tip counts scattered failures and offers Rewind and add note | X9.3 actual keep-alive pings (advice and guard only), X9.4 comparison against `/compact` and the pinned-notes section, X9.5 lean profiles (only the unused-MCP tip exists). X9.2 warnings for MCP toggles, CLAUDE.md or skill edits and effort changes |
| X10 | Per-account 5h/7d bars in the Accounts card. **Added 2026-12-06:** best-account marker and reason (stale or missing figures are never candidates, never shown as 0), policy rules over folder, model, effort and tag (`route_rules` in settings.json, first match wins, only ever asks, never names a model) with a cold-cache note, burn forecast as a range with confidence from recorded samples (`usage-series.json` next to settings; hidden until 4 samples over 15 minutes) which replaces the 70% threshold where present. Pure logic in `ccx-accounts::route`, tested on steady, bursty, too-little, stale and reset series. **Built since:** reset and threshold notices (`route::changes`: a window that was 50%+ used and is now 10% or less, or the active account crossing 70%; shown as a transcript notice, never for stale figures) | Sidebar-header compact dashboard, rule editor UI (hand-edit settings.json), forecast tuning against recorded real series. **Built since:** "does queued work fit" (`route::queue_fit`: queued count times the last turn length against the forecast range, a note on the queue card; silent without a forecast) |

Read `00-milestones.md` (hard rules), `02-architecture.md` and `03-token-saving.md`
first. Items marked *(verify)* need a recorded fixture or a real check before we rely on them (hard rule 3).
Everything here stays inside the existing rules: only supported `claude` / `cswap` surfaces, no credentials read or
copied, no API calls, no skip-permissions, no real account changes without asking.

## 0. Overview, order and dependencies

| ID | Feature | Needs | Size |
|---|---|---|---|
| X0 | Live settings Claude can edit ("make my theme pink") | nothing | M |
| X1 | Prompt library and message queue (#9) | nothing | S |
| X2 | Git awareness, commits, worktree sessions (#8) | nothing | L |
| X3 | Cross-session search (#2) | M4 wiring (session list, jump-to-message) | M |
| X4 | Cost and token analytics (#3) | X3 indexer, ledger from `03` | M |
| X5 | Permission rule editor (#7) | X6a shared config writer | M |
| X6 | Skills, hooks, MCP, CLAUDE.md manager (#11) | X0 (MCP plumbing) | L |
| X7 | Session branching tree (#5) | M4 wiring, checkpoints | M |
| X8 | Account-aware routing (#16) | M5 (`ccx-accounts`), X4 | M |
| X9 | Token-saving additions (read-dedup, cache-bust warnings, keep-warm, handoff, lean profiles, rewind nudges) | ledger from `03`, `ccx-checkpoint`; X6 for profiles | L |
| X10 | Account pool dashboard, policy routing, burn forecast | M5, X4, X8 | M |

Recommended order: **X0, X1, X2 (a, then b), X3, X4, X6a + X5, X6b, X7, X8**. X0 first because it is small, is the
visible win, and proves the `--mcp-config` plumbing that X6 reuses. X8 is blocked on M5 and stays last. X9 and X10 follow the ledger (`03`) and X4/X8; within X9 the order is X9.1, X9.2, X9.6, X9.3, X9.5, X9.4.

Shared infrastructure, built the first time something needs it:

- **`ccx-config`** (new, pure): model of Claude's config files by scope (user, project, local), a *safe JSON writer*
  (parse with order preserved, touch only the subtree asked for, keep unknown keys, atomic temp-and-rename, timestamped
  backup in `%APPDATA%\ccx\backups\`, refuses to write if the file no longer parses). Used by X5 and X6. Never opens
  `.credentials.json` or `~/.claude-swap-backup`.
- **`ccx-index`** (new): one SQLite file (`rusqlite`, bundled, FTS5) at `%APPDATA%\ccx\index.db`, fed by an incremental
  history scanner. Used by X3 and X4. Memory is bounded by SQLite's page cache setting (target < 20 MB). *(verify
  binary size and RSS impact before committing; fall back to a hand-rolled trigram index if it is too heavy.)*
- **Hook and MCP subcommands on the app binary** (`ccx.exe hook ...`, `ccx.exe mcp-settings`): same pattern already
  planned in `03` section 2.2, so there is one install and nothing extra to ship.

---

## X0. Live settings that Claude can edit

Goal: type "make my theme pink" in a session and watch the app recolour while the reply streams. Also usable for
width, sidebar, font sizes and so on.

### X0.1 What has to change in the app

Today `Settings` has `theme: Mode` (dark or light), `sidebar_open`, `context_open`, `width`, `env`, and `theme.rs` holds
two `const` palettes read through a process-wide mode. Needed:

1. **Theme as data.** `Theme` stays a plain struct of `u32` colours, but the "current theme" becomes a swappable value
   (an `RwLock<Arc<Theme>>` or atomic pointer). The free functions (`theme::bg()` and the rest) keep their signatures,
   so no call site changes.
2. **`ThemeSpec` in settings.** `{ base: dark|light, accent: "#rrggbb", tint: {hue, strength}, overrides: {token: "#rrggbb"} }`.
   A `resolve(spec) -> (Theme, Vec<Warning>)` function derives the whole palette: surfaces step in small lightness deltas
   from `base`, tinted toward `tint.hue`; syntax colours rotate to stay distinct from the accent. Claude supplies two or
   three values, not twenty hex codes.
3. **Contrast enforced at resolve time**, not just in tests: body and muted text 4.5:1, accent text 3:1 on every surface
   (the existing floors in `theme.rs`). Violations are *adjusted* and reported back as warnings ("text lightened to
   keep 4.5:1"). Property test: random accents and tints always resolve to a theme that passes the floors.
4. **Locked tokens.** `danger`, `warn`, `ok` and everything used by the permission card keep fixed, distinct hues, and
   cannot be overridden. A prompt-injected "restyle" must not be able to make a permission card look harmless.
5. **More cosmetic settings**, all schema-validated: `ui_font_size`, `code_font_size`, `density` (compact, normal,
   roomy), `corner_radius`, `animations` on/off, plus the existing width and panel toggles.
6. **Saved themes.** `%APPDATA%\ccx\themes\<name>.json` (a `ThemeSpec`). Settings modal gets a Themes list (apply, rename,
   delete). This also delivers the "user themes" item promised in `00-milestones.md`.

### X0.2 Hot reload

- A watcher thread on `%APPDATA%\ccx\` (OS change events through the `notify` crate or raw `ReadDirectoryChangesW`, no
  polling, so idle CPU stays 0). Debounce about 100 ms, read the file, run it through the same `Settings::from_bytes`.
- Apply only a fully valid file. Corrupt or half-written JSON keeps the last good settings and shows a small toast
  with the parse error. Our own writes carry a `rev` counter so we ignore the echo of what we just saved.
- Results reach the UI through the existing once-per-frame `EventQueue` pattern (wake only on first push), then
  `cx.notify()` on every window. Target: file write to repainted window under 100 ms.
- Because the watcher exists, hand-editing `settings.json` (or asking Claude to `Edit` it) also works live. Invalid
  edits are rejected as above.

### X0.3 The MCP tool surface

`ccx.exe mcp-settings` is a hidden stdio MCP server (hand-written JSON-RPC: `initialize`, `tools/list`, `tools/call`;
about 200 lines, no async runtime, consistent with the "no tokio" decision). ccx passes it at spawn with
`--mcp-config <generated json>` using the absolute exe path (spaces handled). We do **not** pass `--strict-mcp-config`,
so the user's own MCP servers still load. Server name `ccx`, so tools appear as `mcp__ccx__*`.

| Tool | Does |
|---|---|
| `ccx_settings_get` | Current effective settings, the schema (types, ranges, enums, which keys are writable), and the resolved theme tokens |
| `ccx_settings_set {changes}` | Validate every change first, then apply all or none. Returns what was applied plus warnings |
| `ccx_theme_set {base, accent, tint, overrides}` | Build and apply a `ThemeSpec`. Returns the resolved key colours and any contrast adjustments |
| `ccx_theme_save {name}`, `ccx_theme_list`, `ccx_theme_apply {name}` | Named themes |
| `ccx_settings_undo {steps}`, `ccx_settings_reset {keys}` | Go back, or restore defaults for given keys |

Mechanism: the MCP process validates against the shared schema and writes `settings.json` atomically with
`"source": "claude"`; the running app's watcher applies it. No IPC to build, and it still works if the window restarts.
The app writes `applied_rev` to `%APPDATA%\ccx\runtime.json` after applying, and the tool waits up to about 1 s for it,
so Claude can report "applied" or "saved, but the ccx window did not confirm".

Allowlist, not denylist. Writable by Claude: theme spec, width, panel toggles, font sizes, density, radius, animations.
**Never writable by Claude:** `env`, anything that affects process spawn, permission mode, hooks, accounts or
auto-switch, and any path. Those stay in the app's own UI. Values are size-capped.

### X0.4 Safety and control

- Default policy is **Ask, with an opt-in to auto-allow** (owner decision): the normal permission card appears for
  `mcp__ccx__*`, with the usual "allow for session" suggestion, and the card also offers "Always allow ccx appearance
  changes", which flips the setting below. A Settings control (Ask / Allow cosmetic tools / Off) decides it. "Allow" passes
  `--allowedTools mcp__ccx__ccx_theme_set,...` for the cosmetic tools only; "Off" omits `--mcp-config` entirely.
  Changing the policy mid-session respawns with `--resume` (unless a live control request for MCP servers is verified).
- Every external write first snapshots the previous file to `%APPDATA%\ccx\settings-history\` (keep 50). The UI shows a
  10-second toast, "Claude changed your theme. Undo / Keep". Undo restores the snapshot. Reset-to-defaults is always in
  the settings modal.
- A dedicated tool-card body for `ccx_theme_set`: colour swatches of the result and an Undo button.
- No tool reads anything outside `settings.json` and `themes/`. No network. The server is a child of `claude` and is
  covered by the same Job Object kill-tree.

### X0.5 Verify first (fixtures)

1. `--mcp-config` works with `--input-format stream-json` in `-p` mode, and the exact tool-name format.
2. A `can_use_tool` request for an MCP tool: `tool_name`, `input`, and which `permission_suggestions` come back.
3. The `system/init` message lists the MCP server and its status, and what a failed server looks like.
4. Whether `--allowedTools` merges with the user's own settings.
5. Whether there is a live control request to add or remove MCP servers without a respawn.

### X0.6 Phases and acceptance

| Phase | Deliverable | Done when |
|---|---|---|
| P0 | Theme-as-data, `ThemeSpec` + `resolve`, contrast clamping, property tests | tests green, dark and light unchanged pixel-for-pixel |
| P1 | File watcher, hot reload, toast on invalid file, `rev` echo suppression | edit `settings.json` by hand, window updates live (GPUI test and a manual look) |
| P2 | Schema, `ccx mcp-settings` server, fixtures from X0.5 | JSON-RPC test over stdin/stdout; real `claude` lists the tools |
| P3 | Policy setting, undo toast, tool card, saved themes, mock scenario `settings_pink` | mock run recolours and Undo restores |
| P4 | Opt-in real run: "make my theme pink" on a tiny haiku turn | tool call seen, app recoloured, contrast floors held |

Acceptance: a prompt changes the theme in under 100 ms after the tool call returns; invalid input never half-applies;
no path lets Claude change a non-allowlisted key; permission-card styling cannot be altered.

---

## X1. Prompt library and message queue

### Library

- Storage: one markdown file per prompt in `%APPDATA%\ccx\prompts\` (front matter: `name`, `description`, `tags`,
  `scope: global | env:<path>`, `heavy: true|false`). Plain files, so they are easy to edit, back up and sync.
- Variables: `{{name}}` prompts a small fill-in form. Built-ins: `{{selection}}`, `{{clipboard}}`, `{{file}}` (picker),
  `{{branch}}`, `{{git_diff}}` and `{{git_status}}` (from X2, absent until then), `{{env}}` (folder name).
- Invoke from the existing `/` menu (new "Prompts" group, so we reuse `menu.rs` ranking) and from a palette on
  Ctrl+Shift+P. Insert expands into the composer so the user can edit before sending. Expansion happens client-side;
  the CLI just sees text.
- Relationship to Claude Code's own `.claude/commands/*.md` slash commands: they already appear in the `/` list and
  are not duplicated. The library is for ccx-local prompts, with an "Export as Claude command" action.
- `heavy` is read by X8 for the pre-flight usage warning.

### Queue

- Today, text typed while busy is kept as the draft. New: **Enter while busy queues the message**; queued messages show
  as chips above the composer (reorder by drag, edit, remove, "send now" which interrupts first).
- On a `result` event the next item is sent automatically, *except* when: the result is an error, the user interrupted,
  a permission is pending, or the turn ended on a usage limit. Then the queue **pauses** with a banner and a Resume
  button. This keeps the existing rule that a failed-on-limit turn is never resent automatically.
- A library prompt may contain `---` step separators, which enqueue as several items ("run the tests", "fix failures",
  "summarise").
- The queue persists per session in `State` so a restart does not lose it.

Tests: mock scenarios for queue-then-result, queue-then-error (pauses), queue-then-limit (pauses), interrupt clears
nothing but pauses. GPUI test that typing during a queued send keeps focus and draft.

---

## X2. Git awareness, commits, worktree sessions

Decision: shell out to the `git` CLI through `ccx-proc` (hidden spawn, no console flash, `--porcelain=v2 -z`), not
libgit2 or `gix`. It keeps the binary small, matches the user's own git config and credential setup, and ccx never
sees credentials. New crate `ccx-git` (pure parsing plus a thin runner, fixture-tested with recorded porcelain output).

### X2a. Awareness (no writes)

- Branch chip in the top bar (branch, ahead/behind, dirty marker, detached state), replacing nothing, next to the
  environment chip.
- Dirty-files list in the context panel: staged, unstaged, untracked, with per-file diff through `ccx-diff`. Files this
  session edited (from the Edited-files card) are marked.
- Refresh by watching `.git/HEAD` and `.git/index` plus a refresh after each turn's `result`. Debounced, no timers while
  idle. Large repos: `status` runs on a worker thread with a cancel and a time budget, and shows "status slow" rather
  than blocking.

### X2b. Commit what Claude changed

- Select files from the Edited-files card or the dirty list, then **Commit**. A confirmation dialog shows the exact
  `git` command, the file list and the message. The message can be typed or drafted: "Draft with Claude" sends a normal
  prompt turn (so it uses tokens and shows in the transcript), and a free local fallback is a one-line summary of the
  files changed.
- Optional `Co-Authored-By` trailer, off by default, text configurable.
- **No push, force, reset or checkout of the user's work by ccx without its own explicit confirmation**, and push is a
  separate button with its own dialog. Hooks are never skipped (`--no-verify` is never passed).

### X2c. Worktree per session

- **Location (owner decision): the CLI's normal place, `<environment folder>\.claude\worktrees\<name>`.** First,
  *(verify)* the CLI's own supported worktree flag or tool (`claude --help`, docs) and its exact naming, branch naming
  and cleanup behaviour. Prefer the CLI's mechanism, so ccx sessions and CLI-made worktrees look the same and show up in
  each other's lists, per hard rule 3.
- Only if the CLI has no usable mechanism: "New session in worktree" runs
  `git worktree add <env>\.claude\worktrees\<slug> -b ccx/<slug>` and starts the session with that folder as cwd. The
  root is still a setting, but the default is the path above. Since it is inside the repo, check that `.claude/worktrees`
  is ignored (or add it to `.git/info/exclude`, never to a tracked file without asking) so worktrees do not show as
  untracked in X2a's dirty list, and make the dirty list and X3 indexer skip nested worktree folders.
- Disk: worktrees now live on the same drive as the repo, so the free-space warning checks that drive before creating one.
- In the UI a worktree session is a child of its repo environment (grouped under it, badged with its branch), even
  though its canonical path differs.
- Lifecycle on archive or close: offer Keep, Merge into current branch (shows the command and the diff stat first), or
  Delete. Delete refuses when there are uncommitted changes or unmerged commits unless the user confirms those
  specifically; `--force` is never silent.
- Known limits to state in the UI: a fresh worktree has no `node_modules` or build output, and Windows long paths can
  bite. Not solved in v1, only documented.

### X2d. Checkpoints as git objects (optional)

At turn end, snapshot the working tree into a hidden ref (`refs/ccx/checkpoints/<session>/<n>`) using a temporary index
(`GIT_INDEX_FILE`, `write-tree`, `commit-tree`), so no branch or stash is polluted. Restore reads the tree back.
`ccx-checkpoint` stays the default and the only option outside git repos. Decide after X7, since branching wants
reliable per-node file state.

Tests: recorded porcelain fixtures; a temp-repo integration test for status, commit and worktree add and delete; a test
that the delete refuses on a dirty tree.

---

## X3. Cross-session search

Builds on `ccx-history`'s existing cancellable search, which scans files. That is fine for one project and too slow for
"everything, ever". Add a persistent incremental index.

- **Index:** `ccx-index` (SQLite FTS5). The scanner remembers `(file, size, mtime, byte offset indexed)` and, because
  history files are append-only, only reads the new tail. First build runs on a low-priority background thread and can
  be paused; progress shows in the UI. Index is derived data, safe to delete and rebuild.
- **Rows:** one per message part: `session_id`, `env`, `ts`, `role`, `kind` (user, assistant, tool_use, tool_result),
  `tool`, `files` (paths pulled from tool inputs: `file_path` of Read, Edit, Write, MultiEdit, NotebookEdit),
  `text`. Tool results are truncated (about 4 KB) to bound size. A setting excludes tool results entirely, and
  another excludes chosen environments. Index lives only on this machine.
- **Query syntax:** free text plus filters, for example `tool:Bash env:ccx after:2026-11-01 role:user file:chat.rs
  "exact phrase"`. Facet chips in the UI produce the same strings.
- **"Sessions that edited this file":** a facet built from the `files` column for edit-type tools. Reachable from a tool
  card or the Edited-files card ("other sessions that touched this file") and from the search box.
- **UI:** Ctrl+Shift+F opens a palette-style overlay (not a modal wall): results grouped by session, each with the
  snippet, environment, date and match highlights; Enter opens the session and **jumps to the message**. That needs
  jump-to-message by uuid in a resumed history transcript, which is part of this feature if M4 has not already added it.
- **Acceptance:** query across a synthetic set of 500 sessions and about 1 GB of history returns the first page in under
  150 ms; incremental update after a turn under 50 ms; initial index does not push idle CPU above 0 once done;
  index size reported; deleting the index and rebuilding gives identical results (test).

---

## X4. Cost and token analytics

Extends `03-token-saving.md` section 3 and 3b. That plan covers the *live* ledger, meter and suggestions. This adds
the *historical* view. It must not duplicate the `ccx-usage` crate: analytics reads the same ledger types.

- **Sources:** live `usage` and `total_cost_usd` from the stream, plus a **backfill** from history files through the X3
  scanner (assistant messages carry `usage` *(verify: exact fields and whether history lines hold a cost)*).
  Tables in the same `index.db`: per message, `ts, session, env, model, input, output, cache_read, cache_write, cost`.
- **Tokens by default, money only when money is being spent (owner decision).** Every view, chart and table is in
  tokens. Dollar figures appear only for usage that is billed through usage credits (extra usage beyond the plan
  limits) or an API-key session, and only for those turns. Plan usage on a subscription is never converted to dollars,
  so there is no "API-equivalent" number anywhere.
  - *Detecting a billed turn (verify first):* check whether `rate_limit_event` or the `result` event marks overage or
    credit use, and whether an API-key session reports `total_cost_usd` differently from a subscription one. Record a
    fixture of each. If the CLI gives no reliable signal, the fallback is a manual per-session toggle ("this session
    uses credits") and dollars stay hidden until it is on; we do not guess.
  - Where the CLI reports `total_cost_usd` for a billed turn, show that figure as reported. Otherwise compute from
    tokens with an editable per-model price table, labelled "estimate". Prices are data in settings, not hard-coded.
  - A "Credits" strip on the Usage page lists billed turns with their dollars and a running total for the period; it is
    empty and says so when nothing was billed.
- **Views** (one Usage page in the main area, not a modal):
  - Tokens per day and week, stacked by category (new input, cache read, cache write, output). Dollars only on the
    Credits strip (see above).
  - By model, by environment, by session (sortable table), by account once X8 exists.
  - Cache hit rate over time; cold-cache resumes highlighted (ties to the `03` suggestion about cache TTL).
  - Top 10 most expensive turns, each linking to the transcript position.
  - Tool-output share by tool (from our own tool-result sizes, estimates labelled as such).
  - 5-hour and 7-day window share per turn, from `03` section 3b, with its age and precision caveats.
- **Charts:** custom-painted bars and lines in GPUI (no charting crate), following the `dataviz` skill's palette and
  accessibility rules, light and dark.
- **Privacy:** local only, no export that includes prompt text; CSV export of the numbers is fine.
- **Acceptance:** per-turn totals match the CLI's own `usage` numbers; backfill of 500 sessions completes in the
  background without a visible stall; empty and stale-data states are shown honestly rather than as zero.

---

## X5. Permission rule editor

Claude Code stores rules in its settings files: `permissions.allow`, `permissions.ask`, `permissions.deny` in user
(`~/.claude/settings.json`), project (`.claude/settings.json`) and local (`.claude/settings.local.json`) scope. These
files hold no credentials, but ccx has so far only *read* them (to detect `rtk`). **Writing them is a new capability,
so it goes through `ccx-config` and defaults to the narrowest scope.**

- **View:** all rules from all scopes in one list, each with its scope and file, effective precedence (deny beats ask
  beats allow, narrower scope wins) shown as the CLI documents it *(verify against the docs and a fixture before
  claiming it)*, and a badge for rules that are shadowed.
- **Edit:** add, edit, delete, move between scopes. Syntax-checked against the rule forms the CLI accepts
  (`Tool`, `Tool(specifier)`, `Bash(prefix:*)`, path globs for Read and Edit, `WebFetch(domain:...)`, `mcp__server__tool`).
  Writes only the `permissions` subtree, keeps every other key, backs up first, atomic.
- **Test a call:** type or paste a command or path, see which rules match and what decision results. This needs a matcher;
  per rule 3 it is built from the docs and checked against real CLI behaviour with a small fixture set, and is labelled
  **approximate** in the UI until the fixtures cover the forms.
- **Always-allow from the card:** the permission card's existing "allow for session" stays. Add "Always allow in this
  project" which writes a rule to `settings.local.json`, defaulting to the *narrowest* form (exact command, not the whole
  tool) with a live preview of what the rule would also match. `bypassPermissions` is still never offered (existing
  rule), and the default mode is shown read-only here, never changed silently.
- **Hygiene:** warnings for over-broad rules (bare `Bash`, `Bash(*)`, `:*` on `rm`, `git push`, `curl | sh`-shaped
  prefixes); a "unused for 30 days" marker computed from the X3/X4 tool-call history; conflict list.
- **Fired-rule log:** a `can_use_tool` request means no rule allowed the call. A tool call that ran with no request was
  allowed by a rule or mode. We attribute those with the matcher and label the attribution "inferred".
- **Acceptance:** round-trip a settings file with unknown keys and comments-free formatting changes only the
  `permissions` subtree (golden test); invalid syntax is rejected before write; a rule written by ccx is honoured by the
  real CLI (opt-in tiny run).

---

## X6. Skills, hooks, MCP, CLAUDE.md manager

Fills the disabled sections of the settings modal as an **Extensions** area, read-only first.

### X6a. Inventory (read-only) and the shared writer

- **What is loaded in this session** comes from the `system/init` message and the `initialize` control response (MCP
  servers and status, tools, slash commands, and whatever it reports about skills and plugins *(verify the fields)*).
  That is a supported surface, so it is the source of truth for "loaded now".
- **What exists on disk:** CLAUDE.md files (user, project, local, nested, with `@import` resolution and size or rough
  token cost), skills (`~/.claude/skills`, `.claude/skills`, plugin skills; `SKILL.md` front matter), hooks (from the
  settings files, grouped by event and matcher), MCP servers (project `.mcp.json`, and through the CLI for the rest).
- **Hard line:** ccx does **not** open `~/.claude.json` or any credentials file. It can contain account state and MCP
  `env` secrets. For user-scope MCP servers, use `claude mcp list` and `claude mcp get <name>` (supported surface), and
  redact `env` and header values in the UI regardless.
- Each item shows its cost where we can estimate it (instruction bytes, MCP tool-schema size). This feeds the `03`
  suggestions ("many MCP tools loaded, few used").
- Builds `ccx-config` here, so X5 can use it.

### X6b. Editing

- **CLAUDE.md:** edit in a pane using the existing editor widget; warnings for large files, broken `@imports`, duplicate
  instructions across files; "which file did this instruction come from" on hover.
- **Skills:** create from a template, validate front matter (`name`, `description`), open the folder. Enable or disable
  only if the CLI documents a supported switch *(verify; otherwise we do not invent one and show "remove or rename")*.
- **Hooks:** a validated editor over the settings-file `hooks` subtree (event, matcher, command), with a "run this hook
  against a sample payload" dry run. Hooks run arbitrary commands, so adding or editing one always shows the full command
  and asks for confirmation, and it is never writable from the X0 MCP tools.
- **MCP:** add and remove through `claude mcp add` and `claude mcp remove` (supported commands), per-session toggles via
  `--mcp-config` / `--strict-mcp-config` on respawn, status and reconnect from the init data or a control request
  *(verify)*.
- Everything goes through the safe writer with backups. Changes that need a respawn say so and offer "Apply and restart
  session (resume)".
- **Acceptance:** inventory matches what `claude` itself reports for the session; no secret value is rendered or logged
  (test with a fixture config containing fake secrets); round-trip tests as in X5.

---

## X7. Session branching tree

ccx already has fork and rewind (`--resume-session-at` with `--fork-session`). This makes the structure visible.

- **Data:** history lines carry message uuids and parent links *(verify the exact field names)*, so in-file branching
  (rewind and re-answer) is recoverable from the file. Cross-file forks are not guaranteed to be recoverable from the CLI's
  format, so ccx also records its own fork events in `State` (`child_session -> (parent_session, at_uuid, ts)`).
  The tree is the union. History files are never edited.
- **UI:** a Branches view (tab in the context panel, expandable to the main area): a vertical lane graph of turns, each
  node labelled by the first line of the user prompt, the current path highlighted, branch points marked. Click a node to
  open that branch (resume at that uuid), or **Fork from here**. Rename a branch (stored in our `State.names`),
  collapse long linear runs.
- **File state is the hard part.** Conversations branch, working trees do not. Each branch carries its own `ccx-checkpoint`
  snapshots. Switching branches **never** rewrites files silently: the UI shows "files differ from this branch's last
  state (N files)" and offers Restore files (using checkpoints, with a diff preview) or Switch conversation only.
  If X2d is built, restore can use git objects.
- **Compare two branches:** v1 shows the diverging prompts and final assistant messages side by side; v2 adds a file-level
  diff of each branch's last checkpoint.
- **Acceptance:** a synthetic history with three branches (including a cross-file fork) renders the correct tree; opening
  a branch uses the right resume point (mock-claude asserts the flags); restore never runs without confirmation.

---

## X8. Account-aware routing (blocked on M5)

Everything here is advisory by default and uses `ccx-accounts` (`cswap list/status --json`). The M5 rules still apply:
no switch without a confirmation dialog, auto-switch off by default, no automatic resend after a limit failure, tests
against `mock-cswap`.

1. **Tag sessions with their account.** At spawn and after any switch, record the active account's *alias or index*
   (never the email) in `State.sessions[id].accounts[] = {alias, from_ts}`. Show a chip in the session list and header.
   Sessions that predate ccx show "unknown". Account can change mid-session, so it is a list, and X4 uses it to attribute
   usage per account.
2. **Pre-flight warning.** Before sending a prompt that looks heavy (library prompt marked `heavy`, a long queue, an
   approved plan, or a projection from the ledger's tokens-per-percent estimate), compare against the 5-hour and 7-day
   headroom. If usage is over a threshold (default 70%) or the projection exceeds headroom, show a **non-blocking banner**:
   Continue, Switch account (confirmation), Queue until reset (X1 queue plus a countdown to the window reset), or Use a
   smaller model. Honest-precision rules from `03` 3b apply: show data age, hide when stale.
3. **Preferred account per environment.** A setting like "this folder prefers account B". When a session starts and the
   active account differs, ask once ("switch?"); a switch warns how many live sessions it will restart.
4. **Open question, spike before building routing across parallel sessions:** `cswap switch` changes the *global* active
   account, so two simultaneous sessions on different accounts may not be possible without per-process credential
   locations, which would mean handling credential files (hard rule 2). Default answer: **not supported**; routing is
   serialized and advisory. Record what a live `claude` does after a swap only with the owner's permission, per M5.

Acceptance: against `mock-cswap`, the tagging, banner and preferred-account prompt behave; the mock's call log proves no
switch happened without a confirmation; no email appears in `State`.

---

## X9. Token-saving additions

Extends `03-token-saving.md` section 4. Same ledger, same rules.

**Quality rule (applies to every item here and to anything added to `03`):** output quality must be as good as or better
than it would be without the saving. A saving that can plausibly remove information the model needs is either not built,
or is opt-in, visible, reversible and measured. Concretely:

- Default to *no change* when unsure. Failure bias: when a rule cannot prove the model already has the information, it
  does nothing.
- Anything that alters what the model sees is shown to the user with a one-click "undo / send raw".
- Each such feature ships with a golden test of a case where it must **not** fire, not only one where it does.
- Features that change context (X9.1, X9.4, X9.5) are validated on recorded sessions by comparing task outcomes (same
  edits, same answer, tests still pass) with and without the feature, and are held back if any regression shows up.
  The ledger records "saving applied" per turn so this comparison is possible.

### X9.1 Read-dedup hook

A PreToolUse hook (same `ccx.exe hook ...` subcommand pattern as `03` 2.2) intercepts a `Read` of a file the model has
already read *and that is still present in its context*, and returns a short note ("unchanged since turn N, contents are
earlier in this conversation") instead of the file.

- Fires only if **all** hold: file content hash equals the hash at the earlier read (from `ccx-checkpoint`), the earlier
  read was a full read covering the requested range, no `/compact`, rewind or resume-from-summary has dropped that turn
  since, and no Edit/Write/Bash command touched the path in between (a Bash command that could write anywhere disables
  dedup for files under its cwd until the next hash check).
- Any doubt (hash unreadable, file changed, range not covered, earlier read truncated by the CLI) lets the read through.
- Ledger line per fire: path, bytes avoided (estimate, labelled so). Setting to switch it off; list of recent fires so a
  surprising answer can be traced.
- *(verify: that a PreToolUse deny/note with a reason reaches the model in a form it follows, and what the CLI does when
  the hook denies a Read. Record a fixture. Also verify that "earlier read still in context" can be derived from the
  stream, since the CLI may clear old tool results.)*
- Acceptance: golden tests for unchanged file (fires), changed file (does not), partial earlier read (does not), after
  compact (does not), Bash-modified tree (does not). On a recorded long session, tokens saved are reported and the task
  outcome is identical.

**As built (X9.1).** `crates/ccx-app/src/read_dedup.rs`, `ccx hook read-dedup`, installed as a second PreToolUse group
(matcher `Read`) in the same inline `--settings` as the Bash filter hook (`SessionConfig::read_hook`). Setting
`read_dedup` (default on, file only); `CCX_NO_READ_DEDUP=1` bypasses it. Differences from the design above:

- Stateless: the hook replays the session transcript named in the payload (`transcript_path`) and compares the lines the
  model was shown with the file on disk *as text*. That is stronger than a hash and makes the Bash rule unnecessary: a
  file a `Bash` command (or the user) changed simply differs, so the read goes through. A range is served when every
  requested line was shown, identically, by one or more earlier successful reads (two half reads cover a whole read).
- Also lets through: a compact boundary after the read, an Edit/MultiEdit/Write/NotebookEdit of the path after it, a
  subagent call (`agent_id`), images/PDF/notebooks, files over 2 MB or not UTF-8, requests under 1.5 KB, and any result
  format it does not recognise. An earlier read more than 240,000 characters of conversation back also counts as not in
  context (stand-in for the CLI clearing old tool results).
- The refusal is `permissionDecision: "deny"` whose reason starts with `[ccx read-dedup]` and tells the model to repeat
  the same call if it really needs the text; a repeated identical request (seen in the transcript) is always let through,
  so it can never loop. Each refusal appends a `read_dedup` line to the ledger; the Context card shows count, estimated
  tokens kept out (labelled estimate, 24 h) and the latest file names.
- Verified live (2026-12-06, `claude -p --model haiku`, hook via inline `--settings`, tiny two-read scripts):
  the hook fires and the deny reason reaches the model, shown by the CLI as `PreToolUse:Read hook error: [ccx read-dedup] ...`
  with `is_error` true (which is how a repeated request is recognised in the transcript); two Reads issued in parallel
  are correctly not refused; a read under 1.5 KB is not refused; the transcript lines are `N<tab>text`. The first wording
  invited an immediate identical retry (net loss); the shipped wording ("answer from it; only if you can no longer see
  that output, repeat this same Read once") made the model answer from context without re-reading.
- Outcome comparison (2026-12-06). Live A/B, same task (find and fix a bug, with a deliberate second read of the same
  file) on `claude -p --model haiku`, two runs per arm: all four passed the check; with the hook one read was refused in
  each run and cost was within noise (a 4 KB file is too small to matter). Offline over every recorded local session
  (1,632 sessions, 17,301 unique reads, duplicate transcript records removed): only 88 reads (0.5%) repeat an unchanged,
  same-range read with no edit or compact between, about 109k of 19.4M read tokens (0.6%); the other repeats are a
  different range (2,351), after an edit (2,294), changed content (81), after a compact (79) or small (330). Every one of
  the 88 was within 240,000 characters of the first read. `cargo test replay_recorded_sessions -- --ignored` (env
  `CCX_REPLAY_DIR`) replays transcripts through the real `decide`. Conclusion: safe, but worth about 0.6% of Read tokens
  in this usage, so it is not a headline saving; keep it on (no regressions seen) but do not expect X9.1 to move the
  numbers. Edit-then-reread (2,294) and ranged re-reads are the bigger pattern and are not served by this hook.
- Still open: the CLI's own clearing of old tool results (no cleared-result marker appears in any local transcript, so
  the 240k-character bound stays a guess).

### X9.2 Cache-bust warnings

Before an action that invalidates the prompt cache, show what it will cost, non-blocking: toggling an MCP server or tool,
switching model, editing CLAUDE.md or a skill mid-session, changing effort if it changes the prefix, and resuming after
the cache TTL.

- Message: "This re-reads about N tokens at full price (about P% of your 5-hour window)." Estimate from the last turn's
  `cache_read_input_tokens` plus `cache_creation_input_tokens`; shown as an estimate, with data age, per the honest
  precision rules of `03` 3b.
- Offers a cheaper path where one exists ("make this change at the start of the next session", "batch the MCP toggles
  into one restart"). It never blocks or silently defers the action, so it cannot reduce quality.
- Needs X0's settings model to know which changes touch the prefix. *(verify the TTL, and which settings change the cached
  prefix, with a small real run; mark unknown ones as "may".)*
- Acceptance: each action class has a test that warns and one that stays quiet (change that does not touch the prefix).

### X9.3 Break-even keep-warm

Opt-in. The ledger knows the context size, the cache TTL and the idle time. When a cold resume would cost more than
keeping the cache alive, offer to send a minimal keep-alive request before the TTL expires, up to a user-set cap.

- The decision is a pure function: `fn(context_tokens, ttl, idle, price_ratio) -> Advice` with the maths shown in the
  UI ("keep warm costs about X, a cold resume costs about Y"). Off by default, never starts by itself without the setting.
- Quality impact: none by design. The keep-alive must not add anything to the conversation the model would see later
  (verify what it does to the transcript; if it adds a turn, use a mechanism that does not, or drop the feature).
- Cost guard: capped count per session and per day; stops when the user is evidently away (long idle) or when the 5-hour
  window is above a threshold. *(verify: that a keep-alive actually refreshes the cache and what it costs, in a real
  haiku-sized trial, with the owner's go-ahead since it spends tokens.)*
- Acceptance: break-even function tested at the boundaries; mock-claude shows pings stop at the cap.

### X9.4 Handoff instead of `/compact`

For a large context, offer a "handoff": start a **new session seeded with a structured summary** instead of running
`/compact`, which makes the model read the whole context once more.

- The seed is built from material ccx already has, not free-form model recall: the task statement, decisions made, files
  touched (from checkpoints), open todos, last failing command and its output, and pinned notes. The user can see and edit
  it before it is sent. A cheap-model pass may draft it only if the result is shown for approval.
- **Quality safeguards:** the original session stays intact and resumable, a "reopen original" button is always shown,
  and the handoff is never automatic. Files and key tool output are referenced by path, so the new session reads what it
  needs fresh rather than relying on a lossy summary.
- Measured against `/compact` on recorded sessions: tokens for the transition and the same-task outcome afterwards.
  If handoff does not match `/compact` on outcome, the feature ships as "experimental" or not at all.
- *(verify: how `/compact` is triggered and what it costs, from `03` section 4, item 1; that a new session can be seeded
  with an initial prompt and keep the same account and environment.)*
- Acceptance: seed content is derived from fixtures deterministically (golden test); original session untouched after a
  handoff; ledger shows both costs.

**As built (X9.3, X9.4).**

- X9.3 is advice only. `keep_warm.rs` has the pure `advise(context_tokens, ttl, idle, price_ratio)` (a 1 h cache write is
  about 20 warm reads) and a `Guard` (per-session and per-day caps, away-user and 5-hour-window stops), all tested at
  the boundaries. The only UI is a tip in the last 5 minutes before the TTL showing the maths. **Nothing is pinged:** a
  keep-alive that adds no turn to the transcript is not verified, and checking it spends tokens, so it waits for the
  owner's go-ahead. There is no setting yet for the same reason.
- X9.4 is built. `handoff.rs` builds the seed from the first and latest user messages, open todos, files touched and the
  last failed call (golden test). The "Hand off" button on the context and cache-cold tips opens a new session in the
  same folder with the seed in the message box to edit; it is never sent automatically and the original stays parked in
  the sidebar. The seed has no pinned notes (ccx has none).
- **Handoff vs `/compact`, 46 real compactions** (45 auto, 1 manual, from `~/.claude/projects` transcripts; the seed was
  rebuilt from each pre-compact segment with the same fields): the context being compacted was a median ~365K tokens
  (mean ~499K). `/compact` has to read all of it and write a summary of a median ~3.3K tokens (mean ~4.1K); a handoff
  seed is a median ~0.7K tokens, about 0.16x the summary, and needs no read of the old context. Where `durationMs`
  was recorded, a compaction took about 49 s on average. So the transition is far cheaper by handoff, and the new
  session also starts about 2.6K tokens smaller. **Outcome is not measured:** the seed carries no decisions or reasoning,
  which the `/compact` summary does, and the new session must re-read files it needs. Judging that takes paired runs
  of the same task, which spend tokens. Until then handoff stays labelled experimental and is offered beside, not
  instead of, "Compact now".

### X9.5 Lean profiles

A named bundle of model, effort, tool set, MCP servers and an optional append-system-prompt ("quick fix", "deep
refactor", "read-only review"). Stored in the settings model from X0; applied per new session or per environment.

- **Never applied silently.** A profile is chosen by the user, or suggested with its evidence ("server X was not called in
  your last 20 sessions in this folder, about N tokens per turn") and accepted with a click. Showing exactly what a
  profile removes comes with the choice.
- Removing a tool or server can hurt quality, so suggestions are based only on observed non-use (from X3/X4 history),
  never on a guess about what a task might need, and the session header shows the active profile with a one-click
  "add back" for any removed tool (noting the cache-bust cost from X9.2).
- Model/effort downgrades are never part of an automatic suggestion; they are only in profiles the user created or
  explicitly picks. The default profile changes nothing.
- Acceptance: a suggestion fires only when the usage evidence is present and does not fire when a tool was used even
  once recently; applying and removing a profile round-trips settings exactly.

### X9.6 Rewind nudges

After a run of failed tool calls or a clearly abandoned approach, suggest rewinding to the last good checkpoint, so the
failed attempts stop being resent on every later turn. Uses the existing checkpoint and rewind code (M3).

- Info-only suggestion with evidence (number of failed calls, tokens they occupy). Never rewinds on its own. A rewind
  keeps the abandoned branch accessible through X7 when that exists, so nothing is lost.
- Tuning: thresholds are settings; the rule must stay quiet while the model is converging (errors decreasing, edits
  landing). Test both cases.
- Quality note: rewind can also *improve* quality (less noise, fewer stale wrong turns), but only if the user keeps the
  lessons; the suggestion offers "rewind and add a one-line note about what failed".

---

## X10. Multi-account additions

Builds on X8. Same M5 rules: advisory by default, no switch without a confirmation dialog, no automatic resend, tests
against `mock-cswap`, no credentials read. All figures keyed by account alias/index, never the email, with data age
shown and hidden when stale (`03` 3b rules).

**Quality rule:** routing and forecasting never change the model, effort or context of a task on their own. A suggestion
may name a different account; it may not downgrade the work to save limits unless the user picks that option.

### X10.1 Account pool dashboard

One panel (and a compact form in the sidebar header) showing every account from `cswap list --json`: 5-hour and 7-day
bars, reset countdowns, burn rate, and a "best account for the next task" marker.

- Data: `cswap list --json` (`usage.fiveHour.pct`, `usage.sevenDay.pct`, `usageAgeSeconds`) only. Never `--token-status`.
  Polling is slow and event-driven (on focus, after a turn ends, on a timer when the panel is open), never a tight loop.
- "Best account" = most headroom in the window that is closest to its limit, shown with its reasoning, and advisory only.
  Switching still goes through the existing confirmation dialog.
- Optional notification when an account's window resets, or when the active account crosses a threshold.
- Stale or failed data shows as "unknown" and never as zero.
- Acceptance: against `mock-cswap` with several accounts, bars, countdowns and the best-account marker are correct; stale
  data is flagged; the mock's call log shows only the approved read commands.

### X10.2 Policy routing

Extends "preferred account per environment" (X8.3) to rules over environment, model, effort and prompt tag, for example
"opus or high effort uses the account with the most weekly headroom", "this folder prefers account B".

- Rules live in settings (X0 schema, `ai_writable: false`). Evaluated at session start and at pre-flight (X8.2); the result
  is an **ask**, not an action: "switch to account B?" with the warning of how many live sessions a switch restarts.
- A rule can name an account but never a model change. If the named account has no headroom, the rule falls back to the
  usual banner with the options from X8.2.
- Cache note: a switch means the new account starts with a cold prompt cache. The prompt shows that cost using the
  X9.2 estimate, so the "cheaper" account is not chosen blindly when the context is large.
- Acceptance: rule evaluation tested as a pure function over fixtures (match, no match, conflicting rules with a stated
  priority order); no switch happens without confirmation in the mock log.

### X10.3 Per-account burn forecast

Using X4 attribution and the tokens-per-percent estimate from `03` 3b, project when each account will reach its 5-hour and
7-day limits at the current pace, and whether the queued work (X1) fits.

- Output is a range with a stated confidence ("about 40 to 70 minutes at the current pace"), not a single number, and it is
  hidden until there are enough samples. Replaces the fixed 70% pre-flight threshold in X8.2 where a forecast is available.
- Honest limits: other sessions, apps and devices move the same limits, so the forecast says "if nothing else uses this
  account". Resolution and staleness caveats from `03` 3b apply.
- Feeds the pool dashboard (X10.1), the pre-flight banner and the reset-aware queue idea (left for later).
- Acceptance: forecast function tested on recorded usage series (steady, bursty, too little data, stale); the range
  contains the true value in the recorded replays used for tuning.

---

## Cross-cutting

- **Performance budget** (from `00-milestones.md`): idle CPU about 0 %, private working set under 150 MB with a long
  session open. New background work (watchers, indexer, git refresh) is event-driven, low priority, cancellable and
  measured; each feature's PR states its memory and startup delta against the M1 baseline.
- **Settings sprawl:** each feature adds settings. They go in the settings modal sections that are currently disabled,
  and every new key is added to the X0 schema with `ai_writable: false` unless it is purely cosmetic.
- **Output quality is a hard constraint on every saving** (see the X9 quality rule): features that change what the model sees default to off or to "ask", are reversible, and are checked against recorded sessions for equal-or-better outcomes.
- **Tests:** keep the pattern of mock-claude scenarios plus pure-crate unit tests; each new subcommand (`mcp-settings`,
  `hook`) gets a stdin/stdout test. Real-CLI tests stay opt-in and `#[ignore]`.
- **Privacy:** none of this puts personal data in outside requests. The index, ledger, prompt library and fork records are
  local files under `%APPDATA%\ccx\`. Docs and fixtures keep emails scrubbed.

## Open decisions for the owner

All decided:

1. X0 settings tools: **ask first, with an option to auto-allow** (see X0.4).
2. X2 worktrees: **`.claude/worktrees` inside the environment folder**, the CLI's normal location (see X2c).
3. X4 cost display: **tokens everywhere; dollars only for turns billed through usage credits** (or an API key). See X4.
4. X5 and X6 writing Claude's settings files: **yes**, project `settings.local.json` by default, with user-scope writes
   needing an extra confirmation.
5. X3 indexing: **include tool results** (truncated to about 4 KB each; the setting to exclude them stays available).
