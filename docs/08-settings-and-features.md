# Settings and features reference

What you can configure in ccx and where it lives. Source of truth for the keys is `crates/ccx-app/src/settings.rs`
(defaults and validation) and `crates/ccx-app/src/theme_file.rs` (theme). Status of each feature is in
`00-milestones.md` and the table at the top of `05-feature-plan.md`; this file describes what exists today.

## Where things live

Everything ccx writes is under `%APPDATA%\ccx` (Settings > Privacy lists it with sizes; nothing is sent anywhere by ccx
itself, and credentials are never stored: account switching goes through `cswap`).

| Path | What | Written by |
|---|---|---|
| `settings.json` | UI settings (table below), versioned | the app; you; Claude |
| `theme.json` | Colour overrides, see [Theme file](#theme-file) | the app; you; Claude |
| `themes\` | Saved theme copies | Settings > Appearance > Saved themes |
| `state.json` | Folder names, pins, archived sessions, per-folder environment variables | the app |
| `drafts.json` | Unsent drafts and the message queue | the app |
| `checkpoints\` | File snapshots behind Rewind (content-addressed, size-capped) | the app |
| `ledger.jsonl` | Token ledger for the output filter (`03-token-saving.md`) | the app |
| `tee\` | Raw output saved when the filter trims a command (pruned) | `ccx filter` |
| `improvements.json`, `backups\`, `runs\` | Retro inbox, backups of files it edits, workflow run records (`07`) | the app |
| `dismissed-tips.json`, `updates.json` | Dismissed tips, last update check | the app |
| `<install dir>\installed.json` | Installed ccx version and install time (decides whether self-update may replace `src\`) | `install.ps1`, the updater |
| `logs\ccx.log` | Log (rotated) | the app |

## Experimental features

Labelled "(experimental)" in the UI because they are not verified or measured end to end. They may change or go.

| Feature | Why |
|---|---|
| Hand off (tips) | Saves tokens but outcome against `/compact` is not measured (`05-feature-plan.md`) |
| Auto-switch (`auto`) | The event `cswap auto` emits for a real switch is unverified (`01-findings.md`) |
| New session from Remote Control (`rc_new_session`) | Not tested with a real phone session (`01-findings.md`) |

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
| `sidebar_w`, `context_w` | 180 to 480, 220 to 520 (px) | 250, 280 | drag the edge | Panel widths |
| `close_to_tray` | bool | true | Window | Close button hides to the tray instead of quitting (Ctrl+Q always quits) |
| `minimize_to_tray` | bool | false | Window | Minimise hides to the tray |
| `discord_rpc` | bool | true | Window | Discord Rich Presence, see [Discord Rich Presence](#discord-rich-presence) |
| `discord_app_id` | 15 to 22 digits | empty | Window | Application id for the presence; pasted in the Window page. Invalid values are dropped |
| `commit_trailer` | one line, up to 200 characters | empty | settings.json only | Trailer line added to commits made from the Git page (for example `Co-Authored-By: Name <mail>`); shown in the confirmation |
| `rc_new_session` | bool | false | Window | A Remote Control prompt starting with `rc_prefix` opens a new session (M7) |
| `rc_prefix` | non-blank string | `ccx new ` | settings.json only | The prefix above. `CCX_NEW_PREFIX` also exists |
| `notify_done` | bool | false | Notifications | Notify when a turn ends while you are elsewhere. Permission requests always notify |
| `auto_update` | bool | true | About | `claude update` and `cswap upgrade` in the background every 12 h, plus new ccx releases from GitHub for installed copies (`09-releases.md`) |
| `model`, `effort`, `ultracode`, `mode` | strings, bool, `default` / `acceptEdits` / `plan` / `auto` | CLI default | the composer chips | Defaults for every new session. `--model` / `--mode` override. No skip-permissions mode is ever accepted |
| `max_live` | 1 to 8 | 4 | Code | Most `claude` processes alive at once; the least recently used idle one is stopped. `CCX_MAX_LIVE` overrides |
| `context_limit` | 100000, 200000, 400000, 600000, or null | null (model's own) | Code | Caps the context window and the meter; applies to new sessions |
| `efficiency` | bool | true | Code | Short efficiency guide appended to Claude's system prompt (`efficiency.rs`); new sessions |
| `thinking_summaries` | bool | true | Code | `--thinking-display summarized`, so "Thought" rows have text; new sessions |
| `output_filter` | bool | true | Code | Route simple `git` and `cargo` Bash calls through `ccx filter` to cut output tokens |
| `filter_over_rtk` | bool | false | settings.json only | Filter even when the global `rtk` hook is installed (otherwise Bash is left to rtk, since two rewriting hooks would race) |
| `claude_customize` | bool | true | Appearance | Tells Claude it is running inside ccx, where `theme.json` and `settings.json` are, and how to rebuild ccx ("make my theme pink"); about 250 cached tokens per request; new sessions |
| `ui_font`, `code_font` | point sizes | 14, 14 | Appearance | UI and code font sizes, applied live |
| `density` | `compact`, `normal`, `roomy` | `normal` | Appearance | Spacing scale |
| `corner_radius` | percent of default | 100 | Appearance | Roundness of cards and buttons |
| `animations` | bool | true | Appearance | Spinners and glow; off removes motion |
| `read_dedup` | bool | true | Code | Refuse a repeat read of an unchanged file range (`03`, X9.1) |
| `index_tool_results` | bool | true | Usage | Also index tool results in the search index (`ccx-index`) |
| `route_rules` | list of rule objects | empty | settings.json only | Account-routing rules over folder, model, effort and tag; first match wins, only ever asks (X10) |
| `auto_retro` | list of folder paths | empty | Self-improvement view (per folder toggle) | Folders where a retro runs automatically when a session ends (`07`, W6) |
| `env` | object of strings | empty | Code (names only) | Extra environment variables for every `claude` process. Values are never shown. Per-folder variables are in the context panel |
| `auto` | object | cswap defaults | Accounts | `cswap auto` options, below |

`auto` keys, each validated against cswap's own range (anything else means cswap's default): `interval` 15 to 600 s,
`threshold` 40 to 99 (5-hour %), `weekly_threshold` 50 to 99, `cooldown` 60 to 3600 s, `strategy` (a cswap strategy
name). Whether auto-switch is *on* is never saved: it is always off at start. "Watch only" reports what it would do
without switching.

## Settings pages (Ctrl+,)

| Page | Contents |
|---|---|
| Appearance | Theme, accent presets, theme file (open, reset), undo, saved themes, "Claude can restyle ccx", zoom, width, frame rate, context panel |
| Accounts | Active account, plan usage, auto-switch on/off/watch-only and its options |
| Window | Close and minimise to tray, Discord presence, new session from Remote Control |
| Usage | Plan limits (5 h and weekly), context window fill, last turn cost, messages sent, live sessions |
| Notifications | Turn-finished notification, test button |
| Privacy | What is stored and its size, open data folder, clear old logs, telemetry as reported by Claude Code |
| Plugins | Read-only: plugins, MCP servers, skills, agents, tools, slash commands, output style, from `system/init` |
| Permissions | Rule list across user, project and local scope, shadowed and redundant badges, hygiene warnings, add, delete, move, "Test a call" (X5) |
| Extensions | CLAUDE.md files, skills, hooks and project MCP servers with load-cost estimates, editors and "Apply and restart session" (X6) |
| Code | New-session defaults, live session limit, context cap, efficiency guide, thinking summaries, env var names |
| Help | Shortcuts and feature overview |
| About | Claude Code version, auto-update, paths of the settings file and log |

The box at the top searches across pages.

## Theme file

`theme.json` applies live and is also what Appearance edits.

```json
{ "accent": "#ec6fa8", "dark": { "bg": "#1a1418" }, "light": { "bg": "pink" } }
```

- Top-level colours apply to both modes; `dark` and `light` sections to one.
- Colours are `#rrggbb`, `#rgb` or one of: pink, red, orange, yellow, green, teal, cyan, blue, purple, magenta, white, black.
- Settable: `bg panel sidebar surface border text dim accent accent_2 on_accent accent_bg user_bg code_bg inline_code_fg inline_code_bg link selection shadow`.
- Giving only `accent` (and/or `bg`) is enough; the rest is derived.
- Contrast floors are always enforced (text 4.5:1, accent 3:1), by moving lightness, so no file makes text unreadable.
- `ok`, `warn` and `danger` are locked: a restyle must not make a permission card look harmless.
- Every change, by you or Claude, keeps the previous file (last 50) for Undo. A broken file keeps the last good theme.

## Discord Rich Presence

Shows "Coding with Claude in ccx", a one-line description, the ccx cover art and icon, "Get ccx" and "Releases" buttons, plus the elapsed time since ccx started, on your Discord profile. Nothing else
is ever sent: no project names, prompts, paths or account details (`crates/ccx-app/src/discord.rs`).

**Setup:** none. It is on by default; switch **Discord Rich Presence** off in Settings > Window. ccx ships its own application id, so the
profile shows "Playing ccx".

**Custom id (optional):** to show a different name, create an application at <https://discord.com/developers/applications>
and paste its Application ID into Settings > Window > **Custom Discord application id** (17 to 20 digits, stored as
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
| Ctrl+Shift+L | Dark / light |
| Ctrl+L | Focus the composer |
| Ctrl+Tab / Ctrl+Shift+Tab | Next / previous live session |
| Ctrl+J | Jump to the next session that needs attention |
| Ctrl+Shift+F | Search all sessions (`ccx-index`) |
| Ctrl+Shift+U | Token history |
| Ctrl+Shift+P | Prompt library |
| Ctrl+Shift+D | Voice dictation |
| Shift+Tab | Cycle permission mode |
| Esc | Interrupt the running turn |
| Ctrl+= / Ctrl+- / Ctrl+0 | Zoom in / out / reset |
| Ctrl+Shift+R | Rebuild and relaunch (needs `--hot`) |
| Ctrl+Q | Quit (even with close-to-tray on) |

In the composer, `/` at the start of a message opens the slash command list and `@` mentions a file (gitignore-aware).

## Command line

```
ccx [--cwd DIR] [--claude PATH] [--env KEY=VALUE]... [--model haiku|sonnet|opus] [--mode default|acceptEdits|plan|auto]
    [--mock [--scenario NAME[,NAME...]] [--delay-ms N]] [--hot] [--resume-session ID] [--bounds X,Y,W,H]
    [--new-instance | --single-instance] [--log SPEC] [--idle-exit SECS] [--auto-prompt TEXT] [--load N] [--stats] [--exit-after SECS]
```

`--mock` runs `mock-claude` and `mock-cswap` (no tokens, no real account). `--hot` enables rebuild-and-relaunch.
`--idle-exit` defaults to 600 s (0 = never). The full list with comments is the header of `crates/ccx-app/src/main.rs`.
`ccx.exe` also has hidden subcommands that `claude` calls: `hook ...` (the Bash and new-session hooks) and `filter`.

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
| `CCX_STATS`, `CCX_BENCH_SESSIONS` | Benchmark and measurement output |

## Features in use today

- **Chat**: streaming transcript, collapsible Thought rows, run captions, Jump to latest, context-window chip, permission and plan cards, Rewind (file checkpoints), queue and drafts, tray with notifications.
- **Sessions**: many at once in the sidebar (up to `max_live` processes), pins, archive, names, per-folder environment variables, search.
- **Accounts**: active account, plan usage, `cswap auto`, usage-limit modal.
- **Token saving**: output filter and ledger (`03-token-saving.md`), efficiency guide, context cap.
- **Customising**: live `theme.json`, saved themes, "make my theme pink", rebuild with `--hot`.
- **Remote Control**: start a new session from a phone prompt (M7).
- **Git**: branch chip, Git page, commit with an explicit confirmation (optionally drafted by Claude on haiku), push (never forced), worktree merge and remove. ccx never passes `--no-verify` or `--force` (`crates/ccx-git`).
- **Search and history**: full-text search over every session (`ccx-index`), token history, session branches page with compare and restore.
- **Config**: permission rule editor, extensions inventory and editors, prompt library, per-account routing and burn forecast, workflows and retro inbox, voice dictation.
