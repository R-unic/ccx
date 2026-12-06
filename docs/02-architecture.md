# Architecture plan (ccx)

Working name `ccx`. Neutral branding, no Anthropic names or logos in the app.

## Workspace layout

```
ccx/
  Cargo.toml            (workspace; CARGO_TARGET_DIR on D: because C: is nearly full)
  crates/
    ccx-proto/    stream-json + control-protocol types and parser (pure, no UI, fixture-tested)
    ccx-proc/     hidden child spawn: CREATE_NO_WINDOW, Job Object (KILL_ON_JOB_CLOSE) for tree kill,
                  .exe/.cmd resolution, quoted paths with spaces
    (ccx-backend/ was planned; the `Backend` trait lives in ccx-history, local only, see "As built" below)
    ccx-session/  SessionActor: owns one `claude` process, state machine, idle-exit/respawn --resume
    ccx-history/  read-only indexer for ~/.claude/projects (mmap + lazy, bounded cache, search)
    ccx-accounts/ cswap wrapper: list/status/switch, `auto` event stream, usage cache
    ccx-md/       incremental markdown -> block model, highlighting on a worker thread
    ccx-app/      GPUI UI: sidebar, chat list, composer, permission modals, tool cards, diffs
    added since:  ccx-diff, ccx-checkpoint, ccx-filter, ccx-usage, ccx-log, ccx-tray, ccx-workflow,
                  ccx-config, ccx-git, ccx-index, ccx-dictate
                  (what each does: `00-milestones.md` section 3)
  fixtures/       recorded real output; mock-claude and mock-cswap replay these
  tools/          mock-claude.exe, mock-cswap.exe (small Rust bins) for tests
  proto/          M1 feasibility prototype (kept for benchmarks)
```

## Process model

- **One OS process per live session** (`claude -p … stream-json`). A `SessionActor` (tokio task) owns stdin/stdout,
  parses lines on a background thread, and sends batched `SessionEvent`s to the UI. The UI never blocks on I/O.
- **Backend abstraction.** The actor spawns via `Backend::spawn(cmd, cwd, env)` and gets back async stdin/stdout/stderr
  plus a kill handle. `LocalBackend` uses a Job Object. A WSL/SSH backend would wrap the command (`wsl.exe -d X --cd …`,
  `ssh host claude …`) and translate paths. An **Environment** is `{backend, root path}`; the id is the canonicalised
  absolute path (this fixes the 8.3 vs long-path duplicate found in M1).
- **Idle policy.** After N seconds with no turn in flight and no pending permission, close stdin and reap the process.
  Next user message respawns with `--resume <session-id>`. The UI keeps the transcript from our own in-memory
  model or the history file, never from the process.
- **Permissions.** Always `--permission-mode default` plus `--permission-prompt-tool stdio`. A `can_use_tool`
  request becomes a modal or an inline card (allow once / deny / allow-for-session using `permission_suggestions`).
  The session shows a badge while waiting, and other environments' badge counts come from the actors' state.
- **Auto-switch.** Off by default, with the ToS-risk note. When on, we run `cswap auto --json` as a child and parse
  its events. We never reimplement the thresholds. On a `switched` event: wait for the current turn to end, kill and
  respawn with `--resume`. If a turn ended with a limit error, show **Continue**, and never resend automatically.
- **Secrets.** No code reads, copies or logs `~/.claude/.credentials.json`, the keychain, or token fields.
  `cswap list --token-status` is never called. Logs redact `Authorization`-like strings anyway.

## Data flow and performance

- Per-session `Vec<Message>` of immutable, `Arc`-shared blocks. Finished markdown blocks are never re-parsed. Only the
  trailing open block is re-parsed per frame. Tool-call JSON args are accumulated and parsed once at `content_block_stop`.
- Stream batching: the producer thread pushes deltas into a small queue. The UI drains it **once per frame**
  (frame callback, not a timer), applies all deltas, then does one `ListState::splice` for the tail item.
- Virtualized `list()` with measured heights cached by (message id, width). Off-screen messages keep only a compact
  block model. Rendered `StyledText` and images live in bounded LRU caches (message count and byte budget).
- Highlighting runs on a worker thread (tree-sitter or syntect, decided by the M2 memory measurement). Plain text shows
  immediately and highlight runs are swapped in when ready. The result is cached per block hash.
- History is lazy. Open the file, index line offsets, and parse only the visible tail and what scroll demands.
  Switching sessions = swap an `Arc`, with no copying. Search uses a background index.
- Idle CPU 0%: no timers while idle. The frame loop runs only while streaming, scrolling or animating.

## UI layout (Claude-Code-like, original styling)

Left rail: environment picker (search, pins, "All"), then the session list for the selected environment (search, rename,
status badges), then the account strip (active account, 5h / 7d usage bars, switch). Centre: transcript with
user/assistant messages, tool cards (collapsed by default, diff view for Edit/Write), permission cards, composer
with attach, model picker, permission-mode picker, interrupt. Keyboard: Enter send, Shift+Enter newline, Esc interrupt,
Ctrl+K environment/session switcher, Ctrl+N new session.

## Testing

- `ccx-proto` parser: unit tests over `fixtures/claude/*.jsonl`.
- `mock-claude`: replays fixtures and speaks the control protocol, covering permissions, interrupt, resume and
  idle-exit without spending tokens.
- `mock-cswap`: serves `fixtures/cswap/*` and records switch calls. No test touches real accounts.
- Live checks (read-only): `cswap list --json`, `cswap auto --once --dry-run --json`, and one tiny haiku run.

## Risks

1. **Highlighting memory and CPU** may push past 150 MB. Mitigation: tree-sitter with only a few languages, load lazily.
2. **GPUI 0.2.2** is a moving API (crates.io release of Zed's framework). Pin the version and isolate it in `ccx-app`.
   Text input and IME are limited, so the composer needs care (GPUI has a text-input example to build on).
3. **Disk**: C: is almost full. Keep `target` on D:. If C: fills up, builds fail confusingly.
4. **cswap and a running `claude`**: we do not rely on a live process picking up swapped credentials. We restart
   it on the next message after a switch, keeping history. Verified working in the app (2026-12-06).
5. **Session rename** has no confirmed supported path yet (see findings).
6. Cold start was 2.4 s on the first run of a fresh exe (AV scan), and 0.66 s after.
7. Per-session `claude` RAM is about 210–270 MB, so the idle-exit policy matters more than the UI's footprint.

## As built (deviations from the plan above; M2 notes first, later ones at the end)

- **No tokio.** `Session` uses three std threads (stdout, stderr, exit watch) and an `EventQueue` the UI drains once per
  frame; the queue wakes the UI only for the first push after a drain. Simpler and lighter than an async runtime.
- **`Transcript` lives in `ccx-session`**, not the app: a pure reducer from events to rows, unit-tested over the fixtures.
  It reports one `Splice` per frame.
- **One list row per markdown block** (not per message). Measured: a single-row 22 KB streaming reply fell to ~27
  renders/s; per-block rows keep 240/s because only visible blocks are built and only the tail is re-spliced.
- **Highlighter = tree-sitter** (rust, python, js/ts, json, bash, toml), lazy per language, 64 KB cap per block.
- **Model / permission mode** change live via `set_model` / `set_permission_mode` control requests (verified). Only
  "default model" respawns the process with `--resume <session-id>`.
- **Permissions in M2** are a minimal Allow once / Deny bar so tool turns cannot hang; nothing is ever auto-allowed.
  Cards, "allow for session" and diffs are M3.
- **Image/file attach: deferred to M3** (image content blocks are still unverified).
- Composer is our own multi-line editor (`shape_text`, IME via `EntityInputHandler`), with undo/redo.
- **Later changes:** several live sessions are a swap of `LiveSession` into `ChatView` (`06-multi-session.md`), not a
  `SessionActor` per session. There is no Ctrl+K switcher (shortcuts built: Ctrl+N, B, L,
  Q, comma, Shift+B, Shift+L, Shift+R, plus Ctrl+Tab, Ctrl+J, Ctrl+Shift+F, U, P, D; full list in `08`). WSL/SSH
  backends: WSL is started (last bullet), SSH is not. Accounts, Git and Workflows are pages opened from bottom-left sidebar buttons, and the
  account state is also a composer chip.
- **WSL sessions (built 2026-12-06, unverified on a real distro).** A folder under `\\wsl$\<distro>` or `\\wsl.localhost\<distro>` runs `claude` inside that distro. `ccx_proc::wsl::wrap` turns the spawn into `wsl.exe -d <distro> --cd <linux path> --exec bash -lc 'exec "$@"' ccx env K=V... claude <args>` (a login shell for `PATH`; stream-json over the same pipes). Path translation covers the distro's own UNC paths and `C:\x` to `/mnt/c/x`, and a parser reads `wsl.exe -l -q`. ccx's hooks (output filter, read-dedup, new-session) are left out of WSL sessions because they are Windows commands. Covered by unit tests only, because WSL is not installed on the dev machine, so hard rule 3 of `00-milestones.md` applies: record a fixture from a real distro before relying on it. **Not done:** listing a distro's `~/.claude/projects` in the sidebar and search (about 20 call sites use `LocalBackend::default_dir()`), git and checkpoints on UNC folders, a distro picker, and SSH (it needs path mapping and a way to read remote history).
