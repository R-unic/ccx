# M15: ChatGPT logins and messages between sessions: what is left

Built: several ChatGPT logins, each in its own `CODEX_HOME` folder and picked per session, and messages between any two
sessions through ccx's broker ([logins](../design/agents.md#chatgpt-logins),
[messages](../design/agents.md#messages-between-sessions-of-any-agent-built-2026-12-18)). The survey of existing account
tools is in [findings/agent-account-tools-2026-12-18.md](../findings/agent-account-tools-2026-12-18.md).

**Needs the owner's OK before it runs:** any login, add, remove or switch of a real account.

## Logins

1. **Two real ChatGPT logins side by side.** Adding a login, signing in, pinning a session and removing the login were tested
   on the mock. Live, only a fresh, signed-out folder beside the existing login was tried.
2. **Move a started conversation to another login.** Codex keeps a conversation in the folder of the login it ran on, so the
   other login cannot open it. It needs either a shared `sessions` folder (a junction) or a copy of the thread. A move also
   starts with a cold prompt cache; that cost is not measured.
3. **Auto-switch.** `cswap auto` is Claude's. For ChatGPT, ccx would watch the usage windows itself (off at every start, with a
   dry run) and offer the move when a turn ends. It needs 2 first. The note on terms of service would name OpenAI too.
4. **Import from `aisw`** (optional; skip if nobody asks). `aisw list codex --json` could list its profiles, each added through
   a normal login. Its files are never copied.

## Messages

1. **The real token cost of the two tools** in each request. The design's figure (about 175 tokens) is estimated from their
   length.
2. **A live message between a Claude and a ChatGPT session.** ChatGPT to ChatGPT ran live in a ccx window; the mixed case is
   tested on the mocks. It needs a real Claude turn.

## Risks to keep in mind

- **Prompt injection through messages.** A message is another model's text. It arrives framed and attributed, never as the
  user's own, and any tool call it leads to still goes through the permission card.
- **`codex app-server` is experimental.** Re-run the fixture and opt-in live tests after a Codex upgrade, and keep reading its
  fields tolerantly.
