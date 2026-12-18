# M15 follow-ups: accounts for any agent, and a ccx messaging broker (planned)

Steps 6 and 8 of [agents.md](agents.md). Evidence for the account part:
[findings/agent-account-tools-2026-12-18.md](../findings/agent-account-tools-2026-12-18.md).

## A. Accounts behind a trait

Today `ccx-accounts` is `cswap`-shaped (list, status, switch, run, auto). Put it behind an `AccountBackend` per agent
with capabilities (`list`, `switch`, `run_pinned`, `usage`, `auto`), so the Accounts page, the composer chip, per-session
pins and routing show only what the active agent's backend offers.

- **Claude:** `cswap`, unchanged.
- **Codex: ccx-owned profiles, no third-party tool (recommended).** A profile is a folder under `%APPDATA%\ccx\codex\<name>`
  used as `CODEX_HOME` for that session's process only. Add = run `codex login` (device auth) hidden with that env, in a
  visible terminal tab so the user completes it. Switching a session's account = restart it on another profile with
  `thread/resume`. ccx stores only a label and a path; it never opens `auth.json`. Usage per profile from
  `account/rateLimits/read` and `thread/tokenUsage/updated`. Auto-switch and routing reuse `ccx-accounts` logic
  (it only asks "switch to account N?").
- **Optional import from `aisw`:** if `aisw` is installed, `aisw list codex --json` can list its profiles for the user
  to adopt as ccx profiles (labels and folders only). Not a dependency; its credential handling stays its own.
- **Never without asking:** adding, removing or logging in an account is an account-changing action, as with `cswap`.
- **Spike (needs the owner's OK, spends no model turns):** start `codex app-server` with a fresh `CODEX_HOME`, call
  `account/read` and `account/rateLimits/read` on the existing login via the user's own home; confirm a second home runs
  beside it and whether config or history must be shared.

## B. Messaging broker

Claude's `SendMessage` reaches only Claude sessions and only inside the CLI. A broker in ccx makes messaging work for
every agent, including Claude to Codex.

- **Registry.** `ccx` already knows every live session (name, folder, agent, busy or idle, pending permission). It writes
  it to a peers file for the guard today; the broker keeps it in memory and answers from there.
- **Tools.** Two MCP tools, `send_message(to, text, notify_when_idle)` and `list_sessions()`, served by a `ccx.exe mcp
  peers` subcommand that talks to the running ccx over the loopback socket with a random token (the M8.3 terminal tools
  and the M7 new-session socket are the pattern). Added to Codex sessions through its MCP configuration; added to Claude
  sessions only when messaging crosses agents, so Claude-only users keep the CLI's own `SendMessage` at no extra token
  cost. **Measure the schema cost per request before shipping** (M8.3 did).
- **Delivery.** Idle target: start a turn whose first user text is the message, framed with sender name and agent (the
  same sender row as today, kept apart from the user's own text). Busy target: queue it and deliver at turn end, or
  `turn/steer` (Codex) when the sender marks it urgent. Held messages keep today's card: **Deliver** or **Drop**, nothing
  automatic, counted as needing permission.
- **Idle subscriptions.** ccx sees every turn end itself (`turn/completed`, Claude's `result`), so `notify_when_idle`
  needs no file reading and no CLI notice: the broker sends the "peer went idle" row and starts the waiter's turn. The
  sidebar's "Waiting for <name>" and "Stop waiting" stay.
- **Guard text.** The conflict guard names a session to message; for a Codex peer the broker tool is the way, so the line
  names `send_message`, not `SendMessage`.
- **Off switch.** `session_messaging` stays the one setting; off means the tools are not offered and inbound is refused.
- **Open:** does Codex's MCP tool call block a turn while the peer is busy? How do two Codex sessions in the same folder
  see each other's edits (the guard's ledger is hook-fed; step 7 of agents.md decides)? What does a message cost in a
  peer's context compared with a hand-off through a file?
