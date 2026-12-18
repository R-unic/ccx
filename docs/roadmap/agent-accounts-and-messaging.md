# M15 follow-ups: accounts for any agent, and a ccx messaging broker (planned)

Steps 6 and 8 of [agents.md](agents.md). Evidence for the account part:
[findings/agent-account-tools-2026-12-18.md](../findings/agent-account-tools-2026-12-18.md). Protocol facts:
[findings/codex-protocol.md](../findings/codex-protocol.md). Nothing here is built; every "measure" is still to do.

**Order.** Both parts need the Codex driver (agents.md step 2) for anything that runs a Codex process. What can be done
before it is marked *no driver needed*. Stages end at a commit with tests passing; none changes Claude's behaviour.

**Needs the owner's OK before it runs** (CLAUDE.md "Learned from retros"): the live Codex spikes A1 and B1 (they use the
ChatGPT login, no model turns for A1, a few for B1), and any login, add, remove or switch of a real account.

## A. Accounts behind a trait

### Decision

Codex accounts are **ccx-owned `CODEX_HOME` profiles**, not a third-party tool. Reasons, from the survey: no existing
tool runs one process on a named account *and* works on Windows *and* reports usage; `aisw` (the best universal one)
only switches the global login; and a profile folder needs nothing from ccx but a path and a label. `cswap` stays the
Claude backend. `aisw` is an optional import source, never a dependency.

Hard rule 2 holds: ccx stores a label and a path, never reads `auth.json` or any token, and takes the account's email
and plan only from the agent's own answer (`account/read`), the way it takes them from `cswap list --json` today.

### A0. The trait (no driver needed)

`ccx-accounts` today is `cswap`-shaped: `Account { number, email, plan, five_hour, seven_day, ... }`, `AccountList`,
`Cswap` (list, status, switch, remove, login, run, auto) and the pure `route.rs` (standing, forecast, routing rules,
preflight), which only reads `AccountList`. The pure half is already agent-neutral; the process half is not.

- New `trait AccountBackend` in `ccx-accounts`, one impl per agent, held per agent by `AccountsState`:
  `agent()`, `capabilities() -> {switch, run_pinned, usage, auto, login, remove}`, `list() -> AccountList`,
  `status()`, `login(n | new, cancel)`, `remove(n)`, `switch(n)` (only if `switch`), and `launch(n) -> Pin` (what a
  session needs to spawn on that account).
- `Pin` (in `ccx-session`) becomes an enum: `Cswap { cswap, account }` (today's shape, same serde so a handed-over
  session still reads) and `CodexHome { dir }`. `SessionConfig::spec` sets `CODEX_HOME` for the second; the first is
  unchanged.
- `Account` gains no Codex-only fields: the 5-hour and weekly windows are the two Claude windows by another name
  (Codex `primary` and `secondary`, each `usedPercent`, `resetsAt`, `windowDurationMins`). The window label comes from
  `windowDurationMins` (300 = "5 h", 10080 = "week"), not from a hard-coded name, so a different Codex plan still
  reads right.
- `AccountsState` keys by `(Agent, number)` instead of `number`; the pin, restart, limit-cache and routing code take the
  key. Mechanical but wide (about 190 references in 20 files under `ccx-app`); do it as its own refactor commit with no
  behaviour change, `cargo nextest run --workspace` green before and after.
- `Capabilities.cswap_accounts` (agent.rs) is replaced by the backend's own capability set; the Accounts page, composer
  chip, auto-switch, routing, "Switch when idle" and the limit modal read it and hide what the backend lacks.
- Tests: the existing `accounts/tests.rs` against mock `cswap` must pass unchanged through the trait; add a mock
  backend with `switch: false` and check the page hides Switch and Auto.

### A1. Spike: Codex profiles (needs OK; no model turns)

On the owner's machine, with the installed `codex` 0.179:

1. Start `codex app-server` with `CODEX_HOME` set to a new empty folder under `D:/ccx-probe/agent-accounts/`. Send
   `initialize`, then `account/read`: expect "not signed in" (`requiresOpenaiAuth`). Record the output.
2. With the **existing** login (the user's own `~/.codex`), send `account/read` and `account/rateLimits/read`. Record
   scrubbed fixtures under `fixtures/codex/` (email to `<email>`). Check the windows and plan fields and what a missing
   window looks like.
3. Sign-in of the fresh folder: try `codex login --device-auth` with the folder's `CODEX_HOME` (the owner completes it in
   the browser). Compare with `account/login/start` over the app-server (does it return a URL ccx can open, as it opens
   `cswap login`'s URL today?). Pick the one that needs no terminal.
4. Run both homes side by side (two app-server processes) and confirm neither disturbs the other.
5. Decide sharing: does a fresh home need the user's `config.toml`, skills, plugins and session history, or can it start
   empty? Symlinks are unreliable on Windows (junctions are not), so the choice is: copy `config.toml` only, junction
   `sessions`, or keep history per profile and make `thread/list` merge across profiles. Write the finding.
6. Does the app-server refresh tokens in place (so a copied `auth.json` would go stale)? If yes, profiles must never be
   copied, only created by login.

Acceptance: a findings file with the fixtures, and each of 3 to 6 answered.

### A2. Profiles store and Codex backend (needs A0, A1)

- `%APPDATA%\ccx\codex\profiles.json`: `[{ id, label, dir }]`, written with the safe JSON writer. `dir` is
  `%APPDATA%\ccx\codex\<id>\` (home for that profile). No credential in it, no copy of any file.
- `CodexBackend`: `list()` starts a short-lived `codex app-server` per profile (parallel, hidden, killed after its
  answers, 15 s timeout) and asks `account/read` and `account/rateLimits/read`; results cached like `cswap`'s (stale
  marker after 10 min). `login(new)` creates the folder and runs the A1-chosen login with `CODEX_HOME` set, forwarding
  the URL or device code to the existing login UI. `remove(n)` asks first, then deletes only the profile folder after
  confirming it is under ccx's own `codex\` directory (never a path from the file alone).
- The default `~/.codex` login appears as profile 0, "Default", read-only: ccx can pin a session to it (no `CODEX_HOME`)
  but never moves, logs out or deletes it.
- Never without asking: add, login, remove. They sit behind the same confirm boxes as `cswap`'s.
- Tests: a `mock-codex` (a sibling of `mock-claude`) that speaks the app-server messages from the A1 fixtures and
  records its `CODEX_HOME`; check list, login, remove and that no file outside the profile dir is touched.

### A3. Per-session pin and routing for Codex (needs A2 and the Codex driver)

- A Codex session pinned to profile N spawns with `CODEX_HOME=<dir>`; "switch account" for a Codex session is a restart
  on another profile with `thread/resume`. The global active login is not touched, so there is no "Switch when idle"
  wait for Codex: the move is per session, using today's "restart never cuts work off" rules.
- Usage: `thread/tokenUsage/updated` and `account/rateLimits/updated` feed the same per-session limit cache as Claude's
  `rate_limit` events; the Accounts bars, chip and usage-limit modal read it unchanged. `rateLimitReachedType` drives the
  modal's "which limit".
- Routing and forecasts (`route.rs`) run on Codex lists as they are; rules that say "switch to account N?" become "move
  this session to profile N?".
- Auto-switch: `cswap auto` is `cswap`'s own logic and is not reimplemented. For Codex, ccx runs its own watch (off at
  every start, with a dry run, like today's) using `route::best_account` and the thresholds in Settings, and only
  *offers* the move on a turn boundary. The terms-of-service note on the auto-switch row also names OpenAI.
- Not measured, to measure: cold-cache cost of a move (Codex caches prompts by account; the confirm box says what it
  knows, as the Claude one does), and the process cost of a profile poll (one app-server per profile per refresh).

### A4. Optional `aisw` import (needs A2)

If `aisw` is on PATH, `aisw list codex --json` (read-only) lists its profiles; offer "Add as ccx profile" which creates a
new ccx profile and runs the normal login, never copying `aisw`'s files. If the `--json` shape is not as documented the
row is hidden. Skip this stage if nobody asks.

### A5. Docs

`design/sessions.md` (accounts section), `design/agents.md`, `settings.md` (profiles file, any new keys),
`findings/` from A1, README, and screenshots of the Accounts page with a Codex profile list from the mock.

## B. Messaging broker

### Decision

A broker inside ccx, offered to agents as two MCP tools, so messaging works between any two sessions: Claude to Claude
(keeps the CLI's own `SendMessage` unless the broker is turned on for crossing), Claude to Codex, Codex to Codex. ccx
already holds every fact the CLI used to carry: who is live, which are busy, when a turn ended.

### B0. In-process broker (no driver needed)

**Core built 2026-12-18:** `ccx_session::broker` is the pure state machine (registry, `send`, queue, hold with `release` and
`drop_held`, idle subscriptions, `remove`, `list_for`; 9 unit tests). **Wired 2026-12-18** with B1 to B3 (tool server, delivery
into either agent, held cards, idle notices as turns; [design](../design/agents.md#messages-between-sessions-of-any-agent-built-2026-12-18));
still open: a live run of a Codex model calling the tools (needs the owner's OK), keeping a Codex waiter alive by its
subscription (B4), and a "Cross-agent messages" switch (B5, only if the tool cost proves worth one).

`ccx-app` module `broker` (pure core in a small crate or `ccx-session` so it is testable without GPUI):

- Registry of live sessions: id, name (the title once it has one), agent, folder, state (idle, busy, waiting for
  permission, parked), unread. Already known to `ChatView`; the broker gets a snapshot when they change.
- `send(from, to, text, notify_when_idle) -> Delivered | Queued | Held | Refused(reason)`.
- Rules: target idle -> deliver now; busy or waiting -> queue and deliver at turn end; a Claude target that
  `session_messaging` says refuses -> `Refused`; a message from a different permission context (today's "held" case)
  -> `Held` with the existing card.
- Idle subscriptions: `notify_when_idle` registers (waiter, target); when the target's turn ends the broker queues the
  "went idle" notice for the waiter. Dropped when either session is closed. This replaces reading the session file
  for Codex; for Claude the CLI's own mechanism keeps working untouched.
- Tests: pure state-machine tests (deliver, queue, hold, refuse, idle subscription, closing a session, several waiters).

### B1. The peers tool server (needs B0; spike needs OK)

- `ccx.exe mcp peers` (a hidden stdio MCP server, same shape as the M8.3 terminal tools in `term_mcp.rs`) exposing
  `send_message(to, text, notify_when_idle?)` and `list_sessions()`. It forwards to the running ccx over the loopback
  socket with a random per-session token (the `new_session.rs` pattern) and prints nothing if ccx is gone.
- Spike: add it to a Codex session through its MCP configuration (as a per-process `-c` override or the app-server's own
  config API; whichever leaves the user's `config.toml` untouched) and confirm Codex lists and calls the tools, shows
  an approval for each call, and that a call does not block a turn longer than the broker takes to answer. Record
  fixtures. A few short real turns: state count and wait for the OK.
- Measure the tool schemas' tokens per request for both agents (M8.3 did this for the terminal tools) and write it down.
  If it is more than a few hundred tokens, offer the tools only when a second live session exists, and restart nothing
  to do so: add them on the next process start.

### B2. Delivery into a Codex session (needs B1 and the driver)

- Idle target: `turn/start` with the message as user input, framed `[from <name> (<agent>)] text`, shown as the same
  separate "message from another session" row as today (not a user message, searchable, kept on reopen).
- Busy target: queue until `turn/completed`; an urgent flag may use `turn/steer`. Default is queue.
- Held messages and the permission rules are the same cards as now ("Deliver to <agent>", "Drop").
- Sender view: `send_message` returns "delivered", "queued behind a running turn" or "held for the user", so the sending
  agent does not poll.

### B3. Delivery into a Claude session from a Codex one (needs B0 and B1)

The CLI has no inbound API for text from outside. Options: send it as a user turn through stdin (same as typing), shown
as a peer row; this is the only one that needs no hook. A pending subscription uses the same path. Check that it does not
count as the user's message for the title, rewind or retro statistics.

### B4. Guard and wording (needs B2)

Where the conflict guard names a session to message (`SendMessage` today), name the right tool for the target's agent
(`SendMessage` or `send_message`). The "Waiting for <name>" row, **Stop waiting**, the sidebar unread dot, the tray
notification and idle-exit rules read the broker's state for Codex sessions, and keep reading the session file for
Claude ones.

### B5. Settings and docs

`session_messaging` stays the single switch; off means no tools offered and inbound refused for every agent. Add a
"Cross-agent messages" row only if B1 shows the tool cost is worth a separate switch. Update `design/sessions.md`
(messages section), `design/agents.md`, `settings.md`, findings from B1.

## Risks

- **Token cost** of the two extra tools in every Codex request: measure in B1, offer only when useful.
- **Prompt injection through messages:** a message is text from another model; it arrives framed and attributed, never
  as the user's own text, and any tool call it prompts still goes through the permission card.
- **Account moves waste cache:** the same warning the Claude confirm shows; not claimed to be cheap.
- **Codex protocol is experimental** (`codex app-server` says so): pin the version it was checked with, re-run the
  fixture tests on upgrade, and keep the field reads tolerant (unknown fields ignored, as `parse_list` does).
- **Wide refactor in A0** touches the accounts code the owner uses daily: do it as one behaviour-neutral commit with the
  existing mock tests as the guard.

## Done when

A0 and B0 merged with no change for Claude users; a Codex profile can be added, listed with its usage, pinned to a
session and moved between with the confirm box; a Claude and a Codex session can message each other, including an idle
subscription, with the tool cost recorded; every new string says which agent it means.
