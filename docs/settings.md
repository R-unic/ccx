# Settings reference

What you can configure in ccx and where it lives. Source of truth for the keys is `crates/ccx-app/src/settings.rs`
(defaults and validation) and `crates/ccx-app/src/theme_file.rs` (theme). What each feature does is in `design/`.

## Where things live

Everything ccx writes is under `%APPDATA%\ccx` (Settings > Privacy lists it with sizes; ccx uploads none of it
itself, and credentials are never stored: account switching goes through `cswap`).

| Path | What | Written by |
|---|---|---|
| `settings.json` | UI settings (table below), versioned | the app; you; Claude |
| `theme.json` | Colour overrides, see [Theme file](#theme-file) | the app; you; Claude |
| `themes\` | Saved theme copies | Settings > Appearance > Theme bank (save, apply, import from a file or the clipboard, copy to share) |
| `state.json` | Folder names, pins, archived sessions, the dragged order of the recent list (drag live rows too; their order lasts until exit), per-folder environment variables, each session's account tags and account pin (numbers only), the names of the MCP servers each session disconnected, which sessions ran on ChatGPT (Codex) rather than Claude (`agents`), the ChatGPT logins ccx added (`codex_logins`: a number and a label), the login each ChatGPT session ran on (`codex_login_of`) and new ones start on (`codex_login_default`; 0 is Codex's own), the separate copy a ChatGPT session works in (`codex_copy_of`), and the separate copies whose merge still waits (`merge_waiting`). One that does not parse is copied to `state.json.bad` before ccx starts empty | the app |
| `drafts.json` | Unsent drafts and the message queue | the app |
| `checkpoints\` | File snapshots behind Rewind (content-addressed, size-capped) | the app |
| `ledger.jsonl` | Token ledger: turn usage, the usage of retro and skill eval runs, and what ccx kept out of the context ([token saving](design/token-saving.md)), and session tags (`terse`, `rc`, `retro-suggested`, each with start and end times; list them with `ccx tags [tag]`; Usage shows a "Sessions by tag" panel comparing turns, output tokens and cost per turn with and without each tag) | the app |
| `tee\` | Raw output saved when the filter trims a command (pruned) | `ccx filter` |
| `improvements.json`, `backups\`, `runs\` | Retro inbox, backups of files it edits, workflow run records ([automation](design/automation.md)) | the app |
| `checks.jsonl` | What checks did: each refusal, warning and call run after a refusal ([W6](design/automation.md#w6-self-improvement-loop), step 17); safe to delete, which lets each session be refused again | the hook |
| `escaped.json` | Which commit each recent `fix` corrected, per repository, so a fix is traced with `git blame` only once ([W6](design/automation.md#w6-self-improvement-loop)); safe to delete | the app |
| `claims.jsonl` | The [commit check](design/agent-tools.md#the-commit-check)'s record: each check with its commits, model, gaps and cost, then what became of them; safe to delete, which empties its panel | the app |
| `trials.jsonl` | One line per session in the trial of a CLAUDE.md line: which lines it was given and which it was counted against ([W6](design/automation.md#w6-self-improvement-loop)) | the app |
| `ccx_tasks.json` | Tasks for ccx itself, from retros, rejected proposals and the weekly check of ccx's own records ([W6](design/automation.md#w6-self-improvement-loop)) | the app |
| `prompts\`, `workflows\` | Prompt library and global workflow files | you; the app |
| `index.db`, `usage-series.json` | Search and token-history index; usage samples for the forecast | the app |
| `codex\<n>\` | One folder per ChatGPT login added in ccx, used as Codex's `CODEX_HOME` ([logins](design/agents.md#chatgpt-logins)). Codex keeps that login and its conversations there; ccx never reads it. Remove on the Accounts page moves it to the Recycle Bin | `codex` |
| `guard\blobs\`, `guard\pre\` | File content before and after each edit in a git checkout, for [`ccx commit-mine`](design/sessions.md#commit-only-my-changes). Files over 2 MB are not kept; blobs go after a week, or oldest first past 100 MB | `ccx hook guard` |
| `guard\edits.jsonl`, `guard\peers.json`, `guard\locks\`, `guard\bash\`, `guard\log.jsonl` | Conflict guard and build lock ([sessions](design/sessions.md#conflict-guard)): which session edited which file (pruned to a week past 1 MB), the running sessions' names and agents, build locks, shell calls' time windows (kept 10 min after the call), and one line per check of a hook for the cost report | `ccx hook guard`, `ccx hook shell`, the app |
| `early-copies\` | One note per separate copy made before its first message ([sessions](design/sessions.md#claude-starts-before-you-press-enter)), so an unused one is removed even after a crash | the app |
| `check\` | Per checkout: how often each test failed in a full run and passed alone, and the files [`ccx check`](design/agent-tools.md) last passed on; `last.txt` holds the output of a failed build that was too long to print | `ccx check`, `ccx hook test-note` |
| `chat\` | Working folder of [No folder](design/interface.md) sessions: empty unless Claude writes a file there | the app, Claude |
| `turns.jsonl` | One line per turn: time in the model, tools and waiting for you (`turn_timing`) | the app |
| `dismissed-tips.json`, `updates.json` | Dismissed tips, last update check | the app |
| `<install dir>\installed.json` | Installed ccx version and install time (decides whether self-update may replace `src\`) | `install.ps1`, the updater |
| `logs\ccx.log` | Log (rotated) | the app |
| `logs\health.jsonl` | Rare events ccx measures about itself: slow UI-thread steps, processes that got no message, agent messages it does not read, errors it showed (their text) and start-up time. Never sent; rotated at 512 KB; not written with `self_audit` off ([W6](design/automation.md#w6-self-improvement-loop)) | the app |

## Experimental features

Labelled "(experimental)" in the UI because they are not verified or measured end to end. They may change or go.

| Feature | Why |
|---|---|
| Terse replies (`terse_output`) | 18 % fewer output tokens across 8 prompts (code fixes and analysis answers) with no drop in a blinded rubric check: 21/24 correct with and without, on single replies without tools. In real sessions the reply text is only about 4 % of a turn's output, so expect a gain of a few percent at most ([measurements](findings/measurements.md)) |
| Hand off (tips) | Saves tokens but outcome against `/compact` is not measured ([X9.4](design/features.md#x9-cache-and-context-savings)) |
| Auto-switch (`auto`) | The event `cswap auto` emits for a real switch is [unverified](roadmap/verification.md) |
| New session from Remote Control (`rc_new_session`) | Not tested with a [real phone session](roadmap/verification.md) |

## settings.json

Edits apply live: ccx watches the file, and a change made by hand or by Claude is applied within a moment with a notice
in the transcript. A file that does not parse is ignored (the current settings stay, an error notice says so). Unknown
keys are dropped on the next save. Invalid or out-of-range values fall back to the default for that key only.
The Settings modal (Ctrl+,) writes the same file.

| Key | Type / allowed | Default | Where in the UI | Effect |
|---|---|---|---|---|
| `theme` | `dark`, `light` | `dark` | Appearance | Base theme (Ctrl+Shift+L toggles) |
| `width` | `narrow`, `medium`, `wide` | `medium` | Appearance | Transcript column width (680, 840, 1040 px) |
| `zoom` | 50 to 200, step 10 (percent) | 100 | Appearance | UI scale (Ctrl+= / Ctrl+- / Ctrl+0) |
| `fps` | 30, 60, 120, 144 | 60 | Appearance | Redraw rate of spinners and the activity glow |
| `sidebar_open`, `context_open` | bool | true, false | Ctrl+B, Ctrl+Shift+B | Left sidebar and right context panel |
| `sidebar_w`, `context_w` | 220 to 480, 220 to 520 (px) | 250, 280 | drag the edge | Panel widths. In a narrow window both are drawn smaller (down to their minimum) so the chat column keeps 560 px; the saved values stay |
| `close_to_tray` | bool | true | Window | Close button hides to the tray instead of quitting (Ctrl+Q always quits) |
| `minimize_to_tray` | bool | false | Window | Minimise hides to the tray |
| `start_hidden` | bool | false | Window | Start with the window hidden in the tray (ignored without the tray icon) |
| `discord_rpc` | bool | true | Window | Discord Rich Presence, see [Discord Rich Presence](#discord-rich-presence) |
| `discord_details` | bool | false | Window | Show the session on screen in the presence |
| `discord_line1`, `discord_line2` | string, up to 128 characters | empty | Window | Your own text for the presence lines, see [Discord Rich Presence](#discord-rich-presence). Empty = the default line |
| `discord_app_id` | 15 to 22 digits | empty | Window | Application id for the presence; pasted in the Window page. Invalid values are dropped |
| `system_prompt` | text, up to 4000 characters | empty | Code | Your own text appended to Claude's system prompt (`--append-system-prompt`) or sent to Codex as its developer instructions, after ccx's own parts; new sessions. Edited in a multi-line box in Settings > Code (saved as you type, Enter adds a line). Gated like `commit_trailer`: edits Claude makes to the file are refused |
| `editor` | program name or full path, such as `rider64` or `code` | empty | settings.json only | Where a clicked file path opens, at its line. Empty: VS Code, VS Code Insiders, Cursor, Windsurf or VSCodium, whichever is found first; with none, safe text files open in their default app and the rest are shown in Explorer |
| `commit_trailer` | one line, up to 200 characters | empty | settings.json only | Trailer line added to commits made from the Git page (for example `Co-Authored-By: Name <mail>`); shown in the confirmation |
| `onboarded` | bool | `false` for a new install | settings.json | The first-run card (which agents you use, sign in) was answered or skipped. A file from before it counts as answered |
| `agents_used` | list of `claude`, `codex`, `local` | `[]` | settings.json | What the first-run card recorded |
| `agent` | `claude` or `codex` | `claude` | Settings > Code > Coding agent | The coding agent new sessions drive ([design](design/agents.md)). Each session keeps the agent it started with; an edit of the file while ccx runs is refused. Codex (ChatGPT) runs `codex app-server`; [what differs](design/agents.md#what-a-chatgpt-session-has) |
| `rc_new_session` | bool | false | Window | A Remote Control prompt starting with `rc_prefix` opens a new session (M7). Its hook runs only in sessions with Remote Control on |
| `rc_prefix` | non-blank string | `ccx new ` | settings.json only | The prefix above. `CCX_NEW_PREFIX` also exists |
| `notify_done` | bool | false | Notifications | Notify when a turn ends while you are elsewhere. Permission requests always notify |
| `loud_alerts` | bool | true | Notifications | While a session waits for you: flash the taskbar button until you return, and put a dot on the tray icon |
| `auto_update` | bool | true | About | `claude update` and `cswap upgrade` in the background every 12 h (on Windows `cswap upgrade` only prints its `uv` / `pipx` command, which ccx then runs), plus new releases from GitHub of `rtk`, if you have it ([how](releases.md#rtk)), and of ccx for installed copies ([releases](releases.md)) |
| `model`, `effort`, `ultracode`, `mode` | strings, bool, `default` / `acceptEdits` / `plan` / `auto` | CLI default | Code, and the composer chips | What every new session starts with. A composer pick replaces that one default. `--model` / `--mode` override for one launch. Changing them in Settings also updates the session on screen if nothing was sent in it. No skip-permissions mode is ever accepted |
| `idle_exit_mins` | 0 to 1440 (UI: 0, 5, 10, 15, 30, 60) | 15 | Code | Minutes a quiet `claude` process is kept before it is stopped (resumed with `--resume` on the next message); 0 = never. Applies at once. Never stops a session that is busy, waiting on a permission, running a background task, waiting on another session or has Remote Control on. `--idle-exit` overrides it for one run |
| `max_live` | 1 to 8 | 4 | Code | Most `claude` processes alive at once; the least recently used idle one is stopped after a confirming second send. `CCX_MAX_LIVE` overrides |
| `context_limit` | 100000, 200000, 400000, 600000, or null | null (model's own) | Code | Caps the context window and the meter; applies to new sessions |
| `twelve_hour` | bool | false | Appearance | Show message and schedule times as `9:41 PM` instead of `21:41` (the account-activity messages stay in UTC 24-hour) |
| `paste_mask_secrets` | bool | true | Code | Mask secrets in text pasted into the message box (`paste_filter.rs`): `sk-ant-` and other API keys, GitHub, Slack and AWS tokens, JWTs, private key blocks, and upper-case `NAME_SECRET/TOKEN/PASSWORD/API_KEY=value` lines (also as `export`, `set` or `$env:` write them; code that only reads a secret, such as `os.getenv("X")` or `$TOKEN`, is left alone). Each becomes `[masked: kind]` and a toast says so. Typed text is never changed |
| `terminal` | bool | true | Code | Side terminal, its header button and the Run button on shell code blocks ([design](design/terminal.md)) |
| `terminal_tools` | bool | false | Code (Claude may use the terminal) | Gives new sessions two MCP tools, `terminal_read` and `terminal_write`, for their own shell; each use still asks ([design](design/terminal.md#claudes-access-m83)). Off until the cost of the two definitions (about 920 bytes; the CLI may defer them behind a `ToolSearch` step) is measured |
| `terminal_shell` | `powershell`, `bash` | `powershell` | Code (Terminal uses Git Bash) | Shell new terminals start: Windows PowerShell or Git for Windows' bash. A WSL folder always gets a shell in its distro |
| `terminal_w` | 300 to 900 (px) | 480 | drag the edge | Terminal panel width, also used by the plan review sidebar; drawn smaller in a narrow window, down to 300, so the chat column keeps 560 px |
| `paste_clean` | bool | true | Code | Remove ANSI escape codes and the earlier redraws of `\r` progress lines from pasted text (same toast) |
| `short_skill_list` | bool | true | Code | List 12 bundled skills by name only (`skillOverrides` in `--settings`, `lean.rs`): about 2,600 tokens less on every request, and Claude can still use them. Skills you wrote or configured are left alone; new sessions, not WSL |
| `claude_connectors` | bool | true | Code | Load the claude.ai connectors. Off passes `disableClaudeAiConnectors`: sessions cannot use them, and each request is about 1,800 to 2,800 tokens smaller; new sessions |
| `efficiency` | bool | true | Code | Short efficiency guide appended to Claude's system prompt (`efficiency.rs`); new sessions |
| `terse_output` | bool | true | Code | Ask Claude for shorter replies (no restating or recapping); new sessions |
| `fast_chip` | bool | true | Code | Show the fast-mode chip |
| `session_messaging` | bool | true | Code | Messages between sessions, Claude or ChatGPT: shown as rows, sessions named after their titles, held messages wait for Deliver or Drop. A session [waiting for another](design/sessions.md#waiting-for-another-session) to go idle is kept running, and the conflict guard's lines say to wait. A first message to a session on [another project](design/sessions.md#messages-to-another-project) is refused once. Off: sessions refuse messages (`crossSessionInbound: "refuse"`); new sessions also get no `ccx-peers` tools (ChatGPT and Claude sessions can message each other through them, see [design/agents.md](design/agents.md#messages-between-sessions-of-any-agent-built-2026-12-18)). |
| `thinking_summaries` | bool | true | Code | `--thinking-display summarized`, so "Thought" rows have text; new sessions |
| `turn_timing` | bool | true | Code | Record where each turn's time went (V0.3) in `turns.jsonl`: numbers and tool names, kept on this PC. Read it with `ccx speed-report` |
| `output_filter` | bool | true | Code | Route `git`, `cargo` and test-runner Bash calls (alone or in `&&` / `||` / `;` chains) through `ccx filter` to cut output tokens; also turns on the bulk-output guard, which refuses once a command that prints a `.jsonl` transcript over 20 KB whole, and adds one note a session beside a `cat` of files that big, which runs (`CCX_NO_BULK_GUARD=1` bypasses it) |
| `filter_over_rtk` | bool | false | Code | Filter even when the global `rtk` hook is installed: ccx's filter then takes the commands it knows, rtk the others. Off: Bash is left to rtk |
| `claude_customize` | bool | true | Appearance | Tells Claude it is running inside ccx, where `theme.json` and `settings.json` are, and how to rebuild ccx ("make my theme pink"); about 250 cached tokens per request; new sessions |
| `ui_font`, `code_font` | 11 to 20, 10 to 20 | 14, 14 | Appearance | UI and code font sizes, applied live |
| `density` | `compact`, `normal`, `roomy` | `normal` | Appearance | Spacing scale |
| `corner_radius` | 0, 50, 100, 150, 200 (percent) | 100 | Appearance | Roundness of cards and buttons |
| `animations` | bool | true | Appearance | Spinners and glow; off removes motion |
| `link_previews` | bool | true | Privacy | Resting on a link in a reply for 0.6 s requests that page (`curl.exe`, no cookies, never a local or private network address) and shows its embed data in a bubble. Off: nothing is requested and no bubble shows |
| `read_dedup` | bool | false | Code | Refuse a repeat read of an unchanged file range ([X9.1](design/features.md#x9-cache-and-context-savings)). Off by default: its hook adds about 24 ms to every Read |
| `conflict_guard` | bool | true | Code | Tell a session about another session's uncommitted edits before it edits the same file, and refuse once a `git add`/`git commit` of files only another session changed ([sessions](design/sessions.md#conflict-guard)), and keep edited files' content so [`ccx commit-mine`](design/sessions.md#commit-only-my-changes) can split a shared file. New sessions |
| `partial_commits` | bool | true | Code | `ccx commit-mine` commits the files it can and lists those it leaves out (another session's, shared lines, ...) and named paths with no changes ([sessions](design/sessions.md#commit-only-my-changes)). Off: any of those commits nothing. At once |
| `build_lock` | bool | true | Code | One build or test at a time per checkout across sessions ([sessions](design/sessions.md#build-lock)). New sessions |
| `test_note` | bool | true | Code | After a failed `cargo test`, run the failed tests again, each alone, and say which are flaky ([agent tools](design/agent-tools.md)). Claude, new sessions |
| `ccx_check` | bool | true | Code | `ccx check` tests only what the uncommitted files can affect ([agent tools](design/agent-tools.md)). Off: every test. At once |
| `prewarm` | bool | true | Code | Start `claude` before the first message: for a new session when it opens, for one on a separate copy or a reopened one when you begin to write ([sessions](design/sessions.md#claude-starts-before-you-press-enter)). No tokens spent until you send |
| `worktree` | bool | false | Start screen, composer chip | The last "Work on a separate copy" (git worktree) choice; new sessions in a git project start with it |
| `remember_worktree` | bool | true | Code | Keep that choice for new sessions. Off: each one starts without a separate copy |
| `auto_separate_copy` | bool | true | Code | A new session in a git project turns the separate copy on while another session is working in the same folder, and off again if that ends before anything is sent |
| `auto_merge_worktree` | bool | false | Code | After a turn ends in a session worktree with everything committed, merge it into the main checkout ([X2](design/features.md#x2-git-and-worktrees)). An edit to the file while ccx runs is refused |
| `confirm_auto_merge` | bool | true | Code | Ask (Merge or Not now) before `auto_merge_worktree` merges. An edit to the file while ccx runs is refused |
| `index_tool_results` | bool | true | Usage | Also index tool results in the search index (`ccx-index`) |
| `route_rules` | list of rule objects | empty | settings.json only | Account-routing rules over folder, model, effort and tag; first match wins, only ever asks (X10) |
| `learned_lines` | list of strings (at most 10) | empty | Self-improvement view, "Use everywhere"; Settings > Code, "Remove" | Lines several projects learnt, added to every new Claude session's prompt unless its CLAUDE.md says them ([W6](design/automation.md#w6-self-improvement-loop), step 19). Gated like `system_prompt` |
| `auto_retro` | list of folder paths | empty | Self-improvement view (per folder toggle) | Folders where a retro runs automatically when a session ends: of that session, or of a failure it hit that keeps coming back ([W6](design/automation.md#w6-self-improvement-loop)) |
| `retire_proposals` | boolean | true | `settings.json` only | Offer to remove accepted CLAUDE.md lines that do nothing ([W6](design/automation.md#w6-self-improvement-loop)); no tokens, nothing removed without Accept |
| `commit_retro_changes` | boolean | true | `settings.json` only | Commit the CLAUDE.md or skill change that accepting or reverting a proposal makes, that file alone, when it is tracked and had nothing uncommitted ([W6](design/automation.md#w6-self-improvement-loop)) |
| `self_audit` | boolean | true | `settings.json` only | Record rare events about ccx itself (`logs\health.jsonl`). Where ccx's source is on the machine, also check them with ccx's log and guard records every 6 hours, see once a week in the last 30 days of sessions whether each saver still pays, and file what is unusual as a task for ccx ([W6](design/automation.md#w6-self-improvement-loop)); local, no tokens |
| `retro_weekly_cap_usd` | number (dollars) | 2 | Self-improvement view (cycles Off, $1, $2, $5, $10) | Most retros, skill evaluations and commit checks may cost in any 7 days; a run that could pass it does not start. 0 = no cap. The spend is kept in `%APPDATA%\ccx\retro_spend.json`. Edits to this key in `settings.json` are refused while ccx runs, like `auto_retro` |
| `retro_agent` | `"claude"` or `"codex"` | `"claude"` | Self-improvement view, "Run retros with" | The agent that runs retros: `claude -p`, or `codex exec` on the ChatGPT login (no weekly cap check, no cost shown, no account pin). Gated like `auto_retro` |
| `codex_model`, `codex_effort` | string or null | null (Codex's default) | model list, with ChatGPT chosen | Model and effort new ChatGPT sessions start with. Kept apart from `model` and `effort`, which are Claude's |
| `retro_codex_model` | string | empty (Codex's default) | none (edit the file) | Model `codex exec` uses for retros. Set it when Codex's default model is rejected by your plan (`gpt-6-luna` worked). Also used by the commit check of ChatGPT sessions. Gated like `auto_retro` |
| `retro_model` | string | `"sonnet"` | Self-improvement view, "Retro model" (Sonnet, Opus, Fable) | The Claude model that reviews friction and proposes changes; a larger one is capped at $1.00 a run instead of $0.25. Gated like `auto_retro` |
| `commit_check` | `"off"`, `"show"` or `"send"` | `"off"` | Code, "Check commits against the request" | After a turn that committed, check the diff against what was asked ([commit check](design/agent-tools.md#the-commit-check)). `show`: a card offers to send the gaps back; `send`: they are sent once. Gated like `auto_retro` |
| `commit_check_model` | string | `"haiku"` | none (edit the file) | The Claude model that does the commit check, on the account retros run on. Gated like `auto_retro` |
| `workflow_agent` | `"claude"` or `"codex"` | `"claude"` | Workflows card, "Run workflows with" | Agent for a workflow's job session unless the workflow file sets `agent`. A Codex job ignores the file's `model` and `allowed_tools`. Gated like `agent` |
| `retro_account` | number (cswap account) | none (the active account) | Self-improvement view, "Run on account" (shown with two or more accounts) | Stored account retros and skill evaluations run on, through `cswap run`, so they draw on its plan limits and leave the active account and your sessions alone. The active account, a missing account or a missing cswap run them as plain `claude`. Gated like `auto_retro` |
| `env` | object of strings | empty | Code (names only) | Extra environment variables for every `claude` process. Values are never shown. Per-folder variables are in the context panel |
| `auto` | object | cswap defaults | Accounts | `cswap auto` options, below |

`auto` keys, each validated against cswap's own range (anything else means cswap's default): `interval` 15 to 600 s,
`threshold` 40 to 99 (5-hour %), `weekly_threshold` 50 to 99, `cooldown` 60 to 3600 s, `strategy` (a cswap strategy
name). Whether auto-switch is *on* is never saved: it is always off at start. "Watch only" reports what it would do
without switching.

## Settings pages (Ctrl+,)

The search box looks through every page at once, matching page names, section headings, setting names and descriptions.
Each result card is headed with its page. Clicking a page clears the search.

| Page | Contents |
|---|---|
| Appearance | Theme, accent presets, theme file (open, reset), undo, saved themes, "Claude can restyle ccx", zoom, width, frame rate, context panel |
| Accounts | Active account, plan usage, auto-switch on/off/watch-only and its options |
| Window | Close and minimise to tray, Discord presence, new session from Remote Control |
| Usage | Plan limits (5 h and weekly), context window fill, last turn cost, messages sent, live sessions |
| Notifications | Turn-finished notification, test button |
| Privacy | What is stored and its size, open data folder, clear old logs, telemetry as reported by Claude Code, link previews |
| Plugins | Plugins, skills, agents, tools, slash commands, output style from `system/init`; MCP servers with Disconnect / Connect (saved by Claude Code for the folder) |
| Permissions | Rule list across user, project and local scope, shadowed and redundant badges, hygiene warnings, add, delete, move, "Test a call" (X5) |
| Extensions | CLAUDE.md files, skills, hooks and project MCP servers with load-cost estimates, editors and "Apply and restart session" (X6) |
| Code | New-session defaults (model, effort, Ultracode, mode), live session limit, context cap, efficiency guide, thinking summaries, env var names |
| Help | Shortcuts and feature overview |
| About | Claude Code version, auto-update, paths of the settings file and log, legal notices (same as the README) |

Each page header has a Docs button that opens the matching section of this file on GitHub.

The box at the top searches across pages.

## Theme file

`theme.json` applies live and is also what Appearance edits. Appearance leaves a file that does not parse as it is and
reports the error. A UTF-8 byte-order mark (Windows PowerShell writes one) is accepted here, in `settings.json` and in
`state.json`.

```json
{ "accent": "#ec6fa8", "dark": { "bg": "#1a1418" }, "light": { "bg": "pink" } }
```

- Top-level colours apply to both modes; `dark` and `light` sections to one.
- Colours are `#rrggbb`, `#rgb` or one of: pink, red, orange, yellow, green, teal, cyan, blue, purple, magenta, white, black.
- Settable: `bg panel sidebar surface border text dim accent accent_2 on_accent accent_bg user_bg code_bg inline_code_fg inline_code_bg link selection shadow`.
- Giving only `accent` (and/or `bg`) is enough; the rest is derived. `user_bg` (your message card) is `accent_bg` unless set.
- Contrast floors are always enforced (text 4.5:1, accent 3:1), by moving lightness, so no file makes text unreadable.
- `ok`, `warn` and `danger` are locked: a restyle must not make a permission card look harmless.
- Every change, by you or Claude, keeps the previous file (last 50) for Undo. A broken file keeps the last good theme.

## Discord Rich Presence

Shows "Coding with agents in ccx", a one-line description, the ccx cover art and icon, "Releases" and "GitHub" buttons, plus the elapsed time since ccx started, on your Discord profile. By default nothing else
is sent (`crates/ccx-app/src/discord.rs`).

**Session details (optional, off by default):** **Show session details in Discord** (`discord_details`) replaces the two
text lines with the title of the session on screen and its status, folder name and model. When more than one session is
working, the status says how many. Long lines are shortened to fit the profile card (the model is dropped first), and
hovering the cover art still shows "ccx, a native desktop client for coding agents". Titles can come from your first prompt,
and anyone who can see your activity sees them. Message text, full paths and account details are never sent.

**Your own text:** **Discord first line** and **Discord second line** (`discord_line1`, `discord_line2`) replace either
line; an empty box keeps the default. The page previews what each line will say.

| Variable | Replaced by |
|---|---|
| `{title}` | Title of the session on screen (empty while it is unnamed) |
| `{status}` | `Working`, `Needs approval`, `Running tasks` or `Idle`, for the session on screen |
| `{project}` | Folder name |
| `{model}` | Model, e.g. `Sonnet 5.5` |
| `{sessions}` | Number of live sessions |
| `{working}` | Number of sessions working now |

For example `{title}` and `{working} of {sessions} sessions busy · {project}`. Variables are filled only while **Show
session details in Discord** is on; otherwise a line that uses one shows the default. Plain text works either way. A part
between `·` separators that comes out empty is dropped, a line with fewer than two characters falls back to the default,
and unknown names stay as typed. Because others see this text, a change to either key in `settings.json` while ccx runs
is refused: edit it in Settings, or restart ccx.

**Setup:** none. It is on by default; switch **Discord Rich Presence** off in Settings > Window. ccx ships its own application id, so the
profile shows "Playing ccx".

**Custom id (optional):** to show a different name, create an application at <https://discord.com/developers/applications>
and paste its Application ID into Settings > Window > **Custom Discord application id** (stored as
`discord_app_id`), or set `CCX_DISCORD_APP_ID` at launch. A custom id wins over the built-in one. Maintainers: the built-in
id is `APP_ID` in `discord.rs`, or set `CCX_DISCORD_APP_ID` when building.

**How it behaves**

- It talks to the Discord **desktop client** over its local pipe. Discord not running is fine: ccx retries every 5 s.
- Switching the setting off clears the presence within about 5 s; switching it on, or changing the id, reconnects within about 5 s.
- One presence per ccx process, shared by all its sessions. Never started with `--mock`.
- If Discord shows nothing: ccx logs nothing about connection failures, so check the basics. The Discord desktop app
  (not the browser) is running, the id is the Application ID (not a client secret), and
  Discord's activity sharing setting is on.

## Keyboard shortcuts

| Keys | Action |
|---|---|
| Ctrl+, | Settings |
| Ctrl+N | New session |
| Ctrl+B | Toggle sidebar |
| Ctrl+Shift+B | Toggle context panel |
| Ctrl+` | Show or hide the side terminal (with it focused, Esc, Ctrl+B, Ctrl+C, Ctrl+L, Ctrl+N, Ctrl+J, Ctrl+K, Ctrl+W and Shift+Tab go to the shell) |
| Ctrl+Shift+C, Ctrl+C with text selected | Copy the terminal selection (Ctrl+C with nothing selected interrupts the program) |
| Ctrl+V, Shift+Insert | Paste into the terminal |
| Ctrl+C with an image open full size | Copy the image (also: right click it or a thumbnail, or their Copy button) |
| Shift+PageUp / PageDown, Shift+Home / End | Scroll the terminal's scrollback (a full-screen program such as `less` gets the keys itself) |
| Ctrl+Shift+L | Dark / light |
| Ctrl+L | Focus the composer |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous live session |
| Ctrl+J | Jump to the next session that needs attention |
| Ctrl+W | Close the session on screen (its history stays). A busy one takes a second press, Esc keeps it. With a dialog or image open, closes that instead |
| Alt+Y / Alt+S / Alt+A / Alt+N / Alt+M | On a permission card: Allow / allow for the session / Always allow in this folder / Don't allow / Tell Claude what to do instead (hints are on the buttons) |
| Ctrl+Shift+F | Search all sessions (`ccx-index`) |
| Ctrl+K | Quick switcher: type part of a session's name or folder, Enter jumps to a live session or opens a recent saved one |
| Ctrl+Shift+U | Token history |
| Ctrl+Shift+P | Prompt library |
| Ctrl+Shift+D | Voice dictation |
| Ctrl+Shift+V (in the message box) | Paste the clipboard text exactly as copied, skipping the paste filter. After a filtered paste, Ctrl+Z then Ctrl+Shift+V |
| Shift+Tab | Cycle permission mode |
| Esc | Close the open dialog, menu or card; with none open, interrupt the running turn |
| Alt+Up / Alt+Down (in the message box) | Move the selected queued message earlier / later (the newest one if none is selected; click a row to select it) |
| Ctrl+= / Ctrl+- / Ctrl+0 | Zoom in / out / reset |
| Ctrl+Shift+R | Rebuild and relaunch (needs `--hot`) |
| Ctrl+Q | Quit (even with close-to-tray on) |

In the composer, `/` at the start of a message opens the slash command list and `@` mentions a file (gitignore-aware).
Double-click selects a word and triple-click a line; dragging after either extends by whole words or lines.

## Command line

```
ccx [--cwd DIR] [--claude PATH] [--env KEY=VALUE]... [--model haiku|sonnet|opus] [--mode default|acceptEdits|plan|auto]
    [--mock [--scenario NAME[,NAME...]] [--delay-ms N]] [--hot] [--resume-session ID] [--bounds X,Y,W,H]
    [--new-instance | --single-instance] [--log SPEC] [--idle-exit SECS] [--auto-prompt TEXT] [--load N] [--stats] [--exit-after SECS]
```

`--mock` runs `mock-claude` and `mock-cswap` (no tokens, no real account). `--hot` enables rebuild-and-relaunch.
A relaunch adds `--adopt` itself (running sessions arrive on stdin); do not pass it by hand.
`--stats` prints a line to stderr every 2 s: redraws a second, rows, and the median and longest `render`, `pump` and
`pump_parked` times in milliseconds (`pump` runs inside `render`) and UI wakes a second. `tools\measure_sessions.ps1`
runs it at 1, 2, 4 and 8 streaming mock sessions ([M9.0](roadmap/parallel-sessions.md)).
`--idle-exit SECS` overrides Settings > Code (`idle_exit_mins`, default 15 min) for that run (0 = never); changing the setting while running replaces it and skips sessions with Remote Control on. The full list with comments is the header of `crates/ccx-app/src/main.rs`.
`ccx commit-mine -m <message> [-m <paragraph>] [-F <file>|-] [--session <id>] -- <paths>...` commits only the calling
session's changes ([sessions](design/sessions.md#commit-only-my-changes)). It exits 0 when it committed (also
when it left some named files out, which it lists; see `partial_commits`), 1 when it committed nothing, 2 for a usage
error. The session comes from `CODEX_THREAD_ID` or `CLAUDE_CODE_SESSION_ID`, which Codex and
Claude Code set for their shell tools. In PowerShell, end the command with `| Out-String`: without a pipe PowerShell does not
wait for `ccx.exe` or show what it says.

`ccx check [--all] [--session <id>]` tests what the uncommitted files can affect and prints only real failures
([agent tools](design/agent-tools.md)). It exits 0 when they pass, 1 when they fail, 2 when it cannot check (not a
cargo project, not a git repository). ccx adds the folder of `ccx.exe` to the end of each session's `PATH`, so agents
find it as `ccx`. A project can set `[workspace.metadata.ccx.check]` (`always`, `used-by`) in its root `Cargo.toml`. In
PowerShell, end it with `| Out-String`.

`ccx speed-report [DIR]` prints where time went: from past transcripts (`DIR`, default `~/.claude/projects`), then from the
turns ccx timed itself.
`ccx.exe` also has hidden subcommands that `claude` calls: `hook ...` (ccx's hooks,
[sessions](design/sessions.md#hooks-around-a-shell-call); they need Claude Code 2.1.139 or later), `filter` and
`mcp` (the stdio MCP server behind `terminal_tools`; it reads `CCX_MCP_PORT` and `CCX_MCP_SECRET`, which ccx sets in
the inline `--mcp-config`, and does nothing useful without a running ccx).

## Environment variables

| Variable | Effect |
|---|---|
| `CCX_LOG`, `--log` | Log filter, for example `debug` or `info,ccx_session=trace` |
| `CCX_LOG_DIR`, `CCX_LOG_STDERR` | Log folder; also log to stderr |
| `CCX_MAX_LIVE` | Overrides the live session limit |
| `CCX_CSWAP` | Path to the `cswap` binary (the mock sets it) |
| `CCX_DISCORD_APP_ID` | Discord application id, used only when none is set in Settings > Window |
| `CCX_NEW_PREFIX` | Overrides the Remote Control new-session prefix |
| `CCX_RAW` | Set to make `ccx filter` pass output through unfiltered |
| `CCX_NO_GUARD`, `CCX_NO_BUILD_LOCK`, `CCX_NO_TEST_NOTE`, `CCX_NO_CHECKS`, `CCX_NO_BULK_GUARD`, `CCX_NO_SEARCH_GUARD` | Set (in a session's environment) to make the conflict guard, build lock, test note, check hook, bulk-output guard or [search guard](design/token-saving.md#searches-beside-rtk) do nothing |
| `CCX_STATS`, `CCX_BENCH_SESSIONS` | Benchmark and measurement output |

## Logging

`%APPDATA%\ccx\logs\ccx.log`, rotated at 2 MB. Logged: startup, every spawn, exits, turn results with cost, permission
decisions (tool name only), interrupts, submit lengths, `cswap` calls (account numbers only) and panics. Prompt text and
emails are not logged, except at `trace`, which records the start of each line sent to `claude`; use it only to debug.
