# Features (X0 to X10)

What exists. Gaps are in [../roadmap/features.md](../roadmap/features.md). All of it follows the hard rules in
[../handoff.md](../handoff.md): supported CLI surfaces only, no credentials, no account change without asking.

## X0. Live theme and settings

`theme.json` and `settings.json` are watched and applied live, so Claude can restyle ccx by editing them; a short
system-prompt paragraph (`customize.rs`) tells it where they are. The palette is derived from `accent`, contrast floors
are enforced, there are presets, saved themes and a 50-step undo (`theme_file.rs`, `theme_store.rs`). Broken JSON is
refused.

There is **no MCP tool**, by choice: its schema would cost tokens every turn. Because the file is the only channel, a
live edit to `env`, `mode`, `auto`, `auto_retro`, `rc_new_session`, `rc_prefix`, `commit_trailer`, `system_prompt`, `discord_app_id`, `discord_line1` or `discord_line2`
is refused, the file is rewritten without it, and a notice names the keys (`settings::refuse_gated`).

## X1. Prompt library

`prompts.rs`: markdown files in `%APPDATA%\ccx\prompts` with `name`, `description`, `tags`, `scope: env:<path>` and
`heavy` front matter. They lead the `/` menu (Ctrl+Shift+P). `{{branch}}`, `{{env}}`, `{{clipboard}}`,
`{{git_status}}` and `{{git_diff}}` are filled in; other variables stay in the message box and are named in a notice.
`---` lines split a prompt into queued steps. Settings > Code saves the message box as a prompt and exports one as a
Claude command. The queue itself is W1.

## X2. Git and worktrees

`ccx-git` shells out to `git` (porcelain v2), so the user's own config and credentials apply.

- Branch chip and Git card: dirty files, which ones Claude edited (this session's edits plus any session's in the guard ledger), refresh on `.git` changes and after each turn.
  Files are ticked one by one, all at once (**Select all** / **Deselect all**) or with **Select Claude's edits**.
- **View changes:** the **▸** beside a file opens its diff under the row, in the same view as the edit cards. It is
  `git diff HEAD` (staged and unstaged together, which is what a commit of the file takes), so line endings and filters
  are git's own. A new file is all additions; an untracked folder shows its first 20 files; a binary file, a pure rename
  or a new file over 512 KB gets one line saying so. Open diffs are read again on every refresh (`.git` changes, after
  each turn, opening the page).
- **Commit** and **push** each need a confirmation showing the exact commands. Never `--no-verify` or `--force`.
  Optional one-line `commit_trailer`. From **Confirm** until git returns, the card says what is running
  (**Pushing…**) and takes no second click.
- **Draft with Claude / ChatGPT:** the session's own agent writes a commit message from the diff (capped at 12 KB). Claude does
  it in one `claude -p` run on haiku with no tools, ChatGPT in one `codex exec` run on the session's model at low effort. The
  text is shown for editing.
- Worktree sessions use `claude --worktree`, with `worktree.baseRef` set to `head` in ccx's inline settings, so the
  copy starts at the current commit (the CLI's default is the remote's default branch). For a ChatGPT session ccx makes the
  worktree itself ([agents](agents.md#separate-copies)). Merge and Remove refuse on
  uncommitted or unmerged work unless you choose "Remove anyway".
- **Merge and remove** (Git card of a session in a worktree, with a confirmation showing the three commands): the same
  checks as the auto-merge above (conflicts found first, main untouched, nothing merged over uncommitted work), then
  `git worktree remove` and `git branch -d`, so nothing is removed unless it is all merged. Only when those checks pass
  does ccx stop the session's process, which holds the folder (a refusal costs it nothing); a turn in progress blocks the
  action. The conversation's folder is gone afterwards, so the view moves to the main checkout and the next message
  resumes the same conversation there (the CLI finds it from the main folder and clears its worktree binding, see
  [findings](../findings/cli-protocol.md#worktree-sessions)). Not yet run through the real window with a live `claude`
  (the tests use the mock, which does not lock the folder).
- **Merge separate copies** (`auto_merge_worktree`, off by default): after a successful turn, a worktree under
  `.claude/worktrees` with commits and nothing uncommitted is merged into the main checkout's current branch. ccx does
  it because the CLI keeps a worktree session's git inside its worktree. A trial merge (`git merge-tree`) finds
  conflicts first, so the main checkout is not touched; Claude is then asked, once, to merge the base into its branch
  and resolve them. Skipped with a notice, which names the files, when it would overwrite uncommitted work in the main
  checkout, or when another merge is in progress. A skipped merge is tried again, without another notice, when any
  session's turn ends or you commit from the Git card, also after its session was closed (a toast says so; not with
  **Ask before merging** on, since nobody is there to ask). The waiting copies are kept in `state.json`, so a restart or
  hot reload of ccx does not forget them. A session in the middle of a turn is left to the end of that turn, and a turn
  that fails or is stopped drops the wait.
  Workflow runs are never merged this way. **Ask before merging** (`confirm_auto_merge`, on by default) runs those
  checks first and shows a card above the composer ("Merge N commits from X into Y?", Merge or Not now); only Merge
  merges, repeating every check. Not now asks again after the next turn. Conflicts are still sent to Claude as before.

## X3. Search

`ccx-index`: SQLite FTS5 in `index.db`, incremental by byte offset. Ctrl+Shift+F, with `tool:`, `file:`, `env:`,
`role:`, `kind:`, `session:`, `after:`, `before:` and quoted phrases. Results are grouped by session; opening one jumps
to the message by content, loading the whole session if needed. Tool results can be excluded, and the build paused.
Measured on 3.7 GB in 1,618 files: first build 91 s in the background, text queries 2 to 30 ms, no-change update
0.17 s.

## X4. Token history

Ctrl+Shift+U: tokens per day by category, totals, cache hit rate, by model, folder and session, and the 10 heaviest
messages, backfilled from history. Retros and skill evals
save no history, so each run's token counts (from its result object, per model, failed runs included) go to
`ledger.jsonl`; they are added to the totals, days and tables (not the heaviest messages) and summed in a
"Self-improvement runs" panel. Runs made before this was recorded are missing. **No dollar figures:** history has no cost and ccx cannot yet tell a credit-billed
turn from plan usage, and plan usage is never converted to dollars.

## X5. Permission rules

`ccx-config` writes Claude's settings files safely (key order and unknown keys kept, backup, atomic rename, refuses a
file that does not parse). Settings > Permissions lists rules across user, project and local scope with shadowed,
redundant and unused-for-30-days marks and hygiene warnings; add, edit, delete, move, and "Test a call". The matcher is
**approximate** and labelled so; it follows the documented rule syntax (`WebFetch(domain:x)` is that host only, absolute
paths are written `//c/...`, `/path` in user settings is under `~/.claude`). User-scope writes need a second click. "Always allow in this folder" on a permission
card writes the narrowest exact rule to `settings.local.json`. A tool row that auto mode's classifier denied ("denied by
the Claude Code auto mode classifier", not the "no verdict" harness failure) shows an "Add allow rule" button with the
same narrowest rule, and "Allow similar calls" with a wider one when it is safe: a shell command keeps its program and
first argument (`Bash(cargo test:*)`), a file call covers its folder (`Edit(src/**)`); risky programs (`rm`, `curl`,
shells), wrappers (`timeout`, `env`), interpreters given code by flag and drive or home roots get no wider form. The offer hides once an allow rule covers the call. Claude retries when asked.

## X6. Extensions

Settings > Extensions: CLAUDE.md files with `@import` resolution and size, skills, hooks and project MCP servers with
load-cost estimates; CLAUDE.md editor, skill template, hook editor with dry run, MCP add and remove through
`claude mcp`, "Apply and restart session". `~/.claude.json` is never opened, and secret values are never shown. The
Plugins page shows what `system/init` listed, plus every MCP server with a Disconnect or Connect button. These send
`mcp_toggle` to the live process, then `mcp_status` and `get_context_usage`, so the list and the context panel update
at once with no restart and no turn. Claude Code saves the choice for the folder, and ccx saves it per session too: the servers a session disconnected are kept by name under its id in `state.json` (`chat/mcp_off.rs`). When that session's process starts or is resumed and reports a server as connected that is on its list, ccx disconnects it again once and says so, which covers another session in the folder having reconnected it. A reconnect removes the name from the list. ccx never connects a server the user did not choose. Not run against a real CLI: only the mock covers the restore, and it is unchecked whether Claude Code's folder saving makes a *new* session in the folder start with the server off (the findings say a new process did). Other live sessions keep their
servers until they restart. The unused-MCP tip points here.

## X7. Branches

The tree is rebuilt from `uuid`/`parentUuid` in history plus ccx's own fork records. A context card and full page offer
Continue from here (forks, confirmed), Rename, Compare, and Restore files (with a list and confirmation; externally
changed files are skipped). File state is per session, not per turn.

## X8. Account-aware routing

Sessions are tagged with the account **number**, never the email. Heavy sends (long text, many attachments, long queue,
or a `heavy` prompt) over 70 % or over the forecast show a non-blocking banner: continue, switch, queue until reset, or
use a smaller model. A folder can have a preferred account, asked once at session start.

**Sessions on different accounts at once** (`chat/accounts/pin.rs`). Each session either follows the active account
(the default) or is pinned to one, chosen with **This session** in the account chip's popover (**Everything** switches
the active account as before). A pin to an account that is not active runs
`cswap run <n> --require-session --share-history -- <ccx's claude arguments>`: cswap builds a per-account profile and
leaves the default login alone, so parallel sessions draw from separate 5-hour and weekly limits and a switch leaves
pinned sessions and their prompt caches alone. ccx reads no credential. The behaviour was verified on a real second
account ([findings](../findings/cli-protocol.md#sessions-on-another-account-through-cswap-run-spike-2026-12-08)); the
wrapper adds about 1.2 s to a launch and 28 MB.

- A pinned session writes Claude's memory without asking, as an unpinned one does (`memory_dir.rs`). Its profile
  reaches the shared history through a link, which made the CLI's safety check ask for every memory write, auto mode
  included. ccx names the real folder under `~/.claude\projects` (`autoMemoryDirectory` in `--settings`); the CLI still
  decides, and ccx answers no prompt itself. Nothing is set when `autoMemoryDirectory` is already set, a settings file
  does not parse, `CLAUDE_CONFIG_DIR` is set, the CLI has no project folder of that name yet, or the name would pass
  200 characters; such a session asks as before. Sessions had waited 11.3 h on these prompts in four weeks, 10.9 h of it
  on two of them ([findings](../findings/memory-prompt-2026-12-29.md)). Not yet seen on a live pinned session.
- Nothing pins without a click; an unpinned setup behaves as before. The pin is saved per session id in `state.json`
  (number only) and applies on resume. The sidebar marks pinned sessions `◉n`.
- Each live process records what it runs on (account, and whether through `cswap run`). A restart is due when that
  differs from what the session wants: after a switch, or a pin change. A working turn finishes first; the restart note
  says the prompt cache starts cold on the new account.
- A pin to the active account runs plain `claude` (cswap refuses a second copy of the default login). When the default
  moves away, that session restarts through `cswap run`.
- Switching the default **to** an account with pinned sessions stops those processes first, because two copies of one
  login can invalidate each other's token. The confirm box names them. **Switch** / **Switch now** stops them at once,
  cutting off a running turn; with **Switch when idle** their turns and background tasks finish first. They come back as plain
  `claude` on their next message.
- Live `rate_limit_event` figures are kept per account. Plan usage, the usage-limit card, pre-flight warnings, forecasts,
  session tags and workflow budgets use the session's own account.
- The Plan usage card also shows "this session N%" under each window: the account's rise in that window since the
  session's first reading on it (baseline: the last figure known for the account, else that first reading). It counts
  other sessions on the same account at the same time too, restarts at a window reset, and clears when the session
  moves to another account. Not measured against real usage.
- The routing banner offers **Move this session to #n** first (a pin), before switching everything.
- The usage-limit card offers **Hand off to #n and continue**, and the slim bar above the composer **Hand off to #n**
  (`chat/limit.rs`): it pins the session to the account with the most room, cancels the wait for the old reset and
  sends "Continue" at once, so work resumes on the other account instead of idling until the reset. The process moves
  with that send (history kept, cache cold). The card also has **Move to #n only** (a pin, still waiting for the
  reset). Offered only where pinning is (see below). Not yet run against a real second account.
- cswap's auto-switch already skips accounts with a live session profile; the popover says so.
- A pinned launch that fails shows cswap's last stderr lines and points to **Follow active**. It never falls back to
  another account by itself. Not offered for WSL folders, API-key sessions, or without `cswap` (a saved pin there is
  dropped with a note).
- Pins are slot numbers: `cswap swap` or `cswap move` repoints them. `cswap run` is marked experimental upstream.
- Without Windows Developer Mode, cswap copies `settings.json` and `CLAUDE.md` into the profile, so edits made inside a
  pinned session are lost at its next launch, and `history.jsonl` (the CLI's prompt history) stays per account.
  Conversation history (`projects/`) is shared, so the sidebar, search and `--resume` work either way.

## X9. Cache and context savings

- **X9.1 Read-dedup** (`read_dedup.rs`, `read_dedup`, off by default since 2026-12-07): refuses a repeat Read of lines the model was already shown
  that are unchanged on disk, once; repeating the same call gets through. It lets through after a compaction or edit,
  for sub-agents, small or non-text reads, and anything it does not recognise. `CCX_NO_READ_DEDUP=1` bypasses it. Worth
  about 0.6 % of read tokens, so not a headline, while its hook adds about 80 ms to every Read
  ([measurements](../findings/measurements.md#ccx-against-the-desktop-app-claudes-speed-2026-12-07)), hence off.
- **X9.2 Cache-cost warnings:** the model picker says what a switch costs; the `cache_cold` tip. The effort picker, the
  MCP server list (Settings > Plugins) and the "Apply and restart session" button (after CLAUDE.md, skill, hook or server
  edits) show a one-line warning with the context size ("expected to re-read ~N tokens at full price"), from
  `tips::cache_change_cost`. Shown only from 30K tokens of context and never once the cache has expired anyway (idle past
  an hour, where the `cache_cold` tip already speaks). The effect is expected from the order of the cached prefix (tools,
  system, messages), not measured on a real session, so the wording says "expected". Advice only; nothing is blocked.
- **X9.3 Keep-warm:** removed. The tip fired before the user had done anything wrong, and tips are for user error only.
- **X9.4 Hand off, experimental** (`handoff.rs`): starts a new session whose message box holds a seed built from the
  first and latest requests, open todos, files touched and the last failure. It is never sent automatically and the
  original stays. Handing off a session that itself began from a seed carries the original task over, not the old seed
  as text. Much cheaper than `/compact` to make, but the outcome is not compared.
- **M10.1 Offer at task boundaries, experimental:** when a turn ends a task (it ran `git commit` with no open task-list
  items, or it finished the list) and the context is 200K or more (3/4 of a smaller window, such as 150K under a 200K
  cap), a card above the message box offers a handoff. Accepting asks the old session for a note under 200 words
  (decisions, rejected approaches, the user's constraints, next step), one turn that costs usage. "Open new session"
  then puts the seed and note in the message box, unsent. After "Not now" it asks again only once the context has
  grown by 50K. Sending anything else in the old session drops the offer. Once the session has been idle past the
  1-hour cache lifetime, the card leads with a plain "Hand off" (seed only, nothing sent to the old session) and keeps
  "Write note first" as the second choice, with its cost: on a cold cache the note turn re-reads the whole context at
  the cache-write rate (one measured case: 145K tokens written for a 476-token note,
  [usage audit](../findings/usage-audit-2026-12-07.md)). Not yet compared with `/compact` or with carrying on (needs
  M10.0).
- **Follow-up sessions, experimental** (`handoff.rs`, `chat/handoff_view.rs`): tell Claude "when you're done, hand
  off X to a new session". Claude ends its reply with the task in a `ccx-next` block, and ccx opens a new session with
  the same folder (or separate copy), model, effort and permission mode and sends it. It starts by itself only when one
  of your messages in that session mentions a hand-off or a new, fresh, next, another or follow-up session, the turn
  ended cleanly with no background tasks or pending permissions, and fewer than 5 follow-ups led there; otherwise a
  card offers **Start it**. The window moves to the new session only if you are on the old one with an empty message
  box. Name an account ("hand the docs off to account 2": its number, email or a part of one email only) and the new
  session is pinned to it (X8, through `cswap run`; the active account is not switched). With none named it keeps the
  old session's pin. A named account that does not exist, is ambiguous or cannot be pinned there starts nothing: a
  notice says why and the card stays. The instruction is part of the "Claude can restyle ccx" system-prompt text, so
  that switch turns it off too.
  Tested with the mock only, not yet with a real `claude`.
- **X9.6 Rewind nudge:** the failed-call tip offers "Rewind and add note".

## X10. Accounts at a glance

Per-account bars, a best-account marker with its reason, `route_rules` (folder, model, effort, tag; first match wins,
only ever asks, never changes the model), a burn forecast (5-hour: pace of the last 45 minutes; weekly: average since the week began), "does queued work
fit", and reset and threshold notices. Stale figures are never shown as zero. Logic is in `ccx-accounts::route`.

An expired login is told apart from stale figures (`Account::login_expired`): cswap says `relogin_required` or
`no_credentials`, `loginExpiresAt` has passed, or a turn on the account failed to authenticate (the CLI's "Failed to
authenticate: …" result, or a 401). The composer chip, the account popover and the Accounts card say so and offer **Sign
in again** (`cswap login <n>`), the switch confirmation warns, and the account is never offered as the best one. A
refused turn's mark lasts until a turn works, a sign-in, or a changed `loginExpiresAt`. cswap's `token_expired` is not an
expired login: that access token is renewed by itself.

## Also

Voice dictation (`ccx-dictate`, Ctrl+Shift+D; a failure message clears after 12 s, on a click or on a session switch), Discord Rich Presence (see [../settings.md](../settings.md)), and hot
reload (`--hot`, Ctrl+Shift+R).
