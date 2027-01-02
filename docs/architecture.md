# Architecture

The crate list is in [handoff.md](handoff.md#repository-layout).

## Process model

- **One `claude` process per live session** (`claude -p … stream-json`). `Session` uses two std threads (stdout,
  which also watches for the exit, and stderr) and an `EventQueue`. There is no async runtime. The queue wakes the UI only for the first push
  after a drain, and the UI never blocks on I/O.
- **Spawn** goes through `ccx-proc`: `CREATE_NO_WINDOW`, a Job Object with `KILL_ON_JOB_CLOSE`, `.exe`/`.cmd`
  resolution and quoting. WSL folders are wrapped in `wsl.exe` (see [design/sessions.md](design/sessions.md)).
- **Rebuild hand-over.** The old `ccx` stops its reader threads (`CancelIoEx`; the bytes of an unfinished line go
  along), duplicates each process, job and pipe handle into the new exe and sends them with the session state as one
  JSON line on its stdin (`--adopt`). The new exe acknowledges through a temp file; only then does the old one close
  its handles and quit. Without an acknowledgement within 30 s it ends the new exe and reads the processes again.
- **Environment** = a project folder, identified by its canonical absolute path (this avoids the 8.3 against long-path
  duplicate). The `Backend` trait lives in `ccx-history`; only the local backend exists.
- **Idle exit.** A session with no turn in flight, no pending permission, no background task, nothing awaited from
  another session and Remote Control off is stopped after the idle time. The next
  message respawns it with `--resume`. The transcript comes from our own model or the history file, never from the
  process.
- **Permissions.** `--permission-mode default` plus `--permission-prompt-tool stdio`. A `can_use_tool` request becomes
  a card that waits for an explicit decision, in the foreground or background.
- **Live changes.** Model and permission mode change through `set_model` / `set_permission_mode` without a restart.
- **Secrets.** No code reads, copies or logs credential files, the keychain or token fields.
  `cswap list --token-status` is never called.
- **Hooks and filters** are subcommands of the app binary (`ccx.exe hook …`, `ccx.exe filter`), injected through one
  inline `--settings` object, so there is nothing extra to install. Claude Code starts them directly, and everything
  around one shell call is one process before it and one after it
  ([sessions](design/sessions.md#hooks-around-a-shell-call)).

## Data flow and performance

- `Transcript` lives in `ccx-session`: a pure reducer from events to rows, unit-tested over the fixtures. It reports
  one `Splice` per frame.
- The UI drains the queue once per frame (not on a timer) and does one `ListState::splice`.
- **One list row per markdown block**, not per message: only visible blocks are built and only the tail is re-spliced.
  A single 22 KB row had fallen to about 27 renders/s.
- Finished markdown blocks are never re-parsed. Tool-call JSON arguments are accumulated and parsed once at
  `content_block_stop`.
- Highlighting is tree-sitter (rust, python, js/ts, json, bash, toml) on a worker thread, lazy per language, capped at
  64 KB per block.
- A `mermaid` fence that parses is drawn as a bare picture, with no code-block bar or buttons (`ccx-app/src/mermaid.rs`:
  `mermaid-rs-renderer` lays it out to SVG in pure Rust, coloured from the active ccx theme and mode; a worker thread
  rasterizes it at 2x and wakes the window, so opening a session never waits on it; cached by source and theme). Until it
  lands a small placeholder shows. Click opens it in the image lightbox (zoom, pan, Copy as PNG). Source that does not
  parse, such as a half-streamed block, stays a normal code block.
- `markdown`/`md` and `html`/`htm` fences get a Source/Preview toggle (starts on Source). Markdown is rendered by the
  normal block view; HTML goes through `ccx_md::html_to_markdown` first, a small tag walker that keeps headings,
  paragraphs, lists, links, tables, `pre` and inline styles and drops scripts, styles and images (shown as
  `[image: alt]`). There is no web engine, so CSS and layout are not applied.
- Pretty blocks from plain markdown (parsed in `ccx-md/src/rich.rs`, drawn in `md_view.rs`; text that does not match
  stays ordinary markdown):
  - a `stats` fence is a card of big-number tiles: optional `# Title` and `source: text` lines, then
    `Label | Value | unit | best` per tile (`best` draws the value green);
  - a `chips` fence is a row of status pills, one `ok|info|warn|err|plain: text` per line;
  - a quote starting `[!NOTE]`, `[!TIP]`, `[!IMPORTANT]`, `[!WARNING]` or `[!CAUTION]` is a tinted callout;
  - a link whose text is only a site name (`[reuters.com](https://...)`) is shown as a source pill.
- History is read lazily and never written to.
- No timers while idle where avoidable; animation stops when the window is not active.

## UI structure

`ChatView` holds window state and the visible session. Other live sessions are parked `LiveSession` values, swapped in
and out with `swap_live!`. The composer is ccx's own multi-line editor (`shape_text`, IME through
`EntityInputHandler`, undo/redo). Accounts, Git and Workflows are pages opened from the bottom-left sidebar buttons.

## Testing

- `ccx-proto`: parser tests over `fixtures/claude/*.jsonl`.
- `tools/mock-claude`: replays fixtures and speaks the control protocol. Scenarios include `simple`, `perm_allow`,
  `perm_deny`, `perm_edit`, `interrupt`, `error`, `image`, `ask`, `limit`, `commit` and `stream:N`.
- `tools/mock-cswap`: serves fixtures, records every argv, and exits 64 on commands the app must never run.
- GPUI tests (`chat::tests` and per-module tests) drive the app against the mocks.
- Real-CLI tests are opt-in and `#[ignore]`d.

## Known risks

- **GPUI 0.2.2** is a moving API. The version is pinned and isolated in `ccx-app`.
- **Disk:** if C: fills up, builds fail confusingly. Keep `target` on D:.
- **`claude` memory** (about 150 to 270 MB per process) matters far more than ccx's own footprint, hence the live cap
  and idle exit.
- **Hidden CLI flags** (`--resume-session-at`, `--thinking-display`) can change on upgrade.
