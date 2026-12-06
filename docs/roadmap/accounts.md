# X8: sessions on different accounts at once (planned)

**Gain:** a switch is global today and restarts every live session. With per-session accounts, parallel sessions draw
from separate 5-hour and weekly limits, and moving one session leaves the others (and their prompt caches) alone.

## Mechanism

`cswap run <n> --require-session --share-history -- <claude args>` (cswap 1.4.0). It builds a per-account
`CLAUDE_CONFIG_DIR` under `~/.claude-swap-backup/sessions/`, runs `claude` there with the default login untouched, and
sends its own notices to stderr, so stream-json passes through. ccx still reads no credential. This replaces the
hand-made config dir of the [spike](../findings/cli-protocol.md): history is junctioned into `~/.claude/projects`
(sidebar, search and `--resume` keep working) and `cswap list` already reports the account's usage.

## Behaviour

- Each session is **Follow active** (default, as today) or **pinned to #n**, chosen in the account chip. Nothing pins
  without a click, and an unpinned setup behaves exactly as before.
- The pin is saved per session id (number only) and applies on resume.
- Changing a pin restarts that session on its next message, with the cold-cache note.
- Pinned to the account that is currently active: spawn plain `claude` (cswap refuses a second copy of the login). When
  the default moves away, restart through `cswap run`.
- Switching the default **to** an account with pinned sessions: stop those processes first (they come back as plain
  `claude`); the confirm box names them, and a busy one finishes first. Two copies of one login can invalidate each
  other's token.
- Auto-switch needs nothing: `cswap auto` already skips accounts with a live session profile. Say so in the UI.
- Not offered for WSL folders, API-key accounts, or without `cswap`.
- A launch failure shows cswap's stderr and offers **Follow active**. It never falls back to another account silently.

## Steps

**0. Spike (owner's OK first: it writes a credential copy for a second account and spends a few tokens).** With #B
not active, run one haiku turn through `cswap run`, using ccx's exact arguments, and record:

- stdin/stdout stream-json, permission prompts and interrupt work through the wrapper; the `--settings` JSON arrives intact;
- `--resume` of a session started on the default login, and the reverse;
- which user config loads. Known risks: `plugins/` is not shared; files imported by `CLAUDE.md` (here `@RTK.md`) are not
  shared; local-scope MCP servers and folder trust live in `.claude.json`; without Developer Mode `settings.json` and
  `CLAUDE.md` are copies, so writes made inside the session are lost at the next launch;
- added launch time and memory of the resident wrapper.

Stop here if resume or the protocol fails.

**1. Spawn.** `SessionConfig` gets `account: Option<u32>`; `spec()` wraps program and arguments as above. `claude` is
then whatever cswap finds on PATH, not `opts.claude`. `mock-cswap` gets a `run` subcommand that starts `mock-claude`.
Tests: argument list, unpinned spec unchanged, WSL ignores the pin.

**2. Account state per session** (the main work, `chat/accounts.rs`).

- Replace `needs_restart`, `previous` and `active_changed` with what each live process runs on:
  `uid -> (account, isolated)`, set at spawn. A restart is due when that differs from what the session wants.
- Key live `rate_limit_event` figures by account number, not one "active" map.
- Make `limit()`, plan usage, the usage-limit dialog, pre-flight and forecasts, session tagging and workflow budgets ask
  for the session's account.
- Check for `claude` spawns outside `session_ctl`; they stay on the default login.

**3. UI.** Account chip: "This session" (pin) next to "Everything" (switch). Routing rules, folder preference and the
usage-limit dialog offer "move this session" first. Mark pinned sessions in the sidebar.

**4. Measure.** Record launch and memory cost in [measurements](../findings/measurements.md), and two sessions running
at once with each account's usage moving separately.

Steps 1 to 3 are testable against the mocks; only step 0 and the final check touch real accounts.

## Limits

- Pins are slot numbers: `cswap swap` or `cswap move` repoints them. The chip shows which account is in use.
- `cswap run` is marked experimental upstream.
