# M11: agent crews (planned)

A group chat with a saved team of agents, each with its own role, model and effort: for example a designer, a builder
and a reviewer. Members talk to each other and `@mention` each other. You can write to all of them or to some, and step
in at any time.

**Gain to prove:** better finished work, or the same work for less, than one session doing all of it: a model chosen per
role, a context per role, and a reviewer that has not seen the author's reasoning. A crew can also easily cost several
times as much, so its cost is shown in the room and measured against a single session.

## What the CLI already gives

Checked on 2026-12-08 against `claude --help` (2.1.339), the code and [findings](../findings/cli-protocol.md). No turns
were run.

- `--model` and `--effort` per process; `SessionConfig` already has both.
- `--append-system-prompt` for the role, verified in stream-json mode. The system prompt is recorded on the first request
  (`--system-prompt-snapshot`, on by default), so editing a role affects new members only, or a running one after it
  compacts.
- Hooks can add context for the model (`additionalContext`, verified after a failed Bash call).

The CLI's own `SendMessage` is not used for the room: it goes from one session to one other, so there is no shared chat,
no message to everyone and no single place to limit or interrupt.

## The room

Each member is its own live `claude` session. **ccx owns the chat**: one ordered log that it delivers to the members.

**Writing.** A member's final reply to a wake is its post in the room. No tool is needed. Text it writes while working
shows in the room as it streams, and its full transcript, with tool calls and diffs, is one click away. A reply of
`pass` is not posted.

**Who wakes.**

| Message | Wakes |
|---|---|
| Yours with no mention, or `@all` | Every member |
| Yours with `@builder @reviewer` | Those two |
| A member's with `@name` (or `@all`) | Those named |
| A member's with no mention | Nobody; it waits for you |

**Everyone reads everything.** A member that was not woken gets what it missed with its next wake. Each message is
delivered to a member once.

**Stepping in.** The message box is always open.

- A message to a busy member reaches it during its turn, at the next tool call, without stopping it. If that cannot be
  done reliably, it is queued for the moment the turn ends, as today.
- **Send now** interrupts the member first.
- **Stop** on a member's chip, and **Stop all**. Stopping also drops wakes that have not been delivered.

**Whose words are whose.** A member's text must never reach another as if you had written it, or one agent could approve
another's risky action. Your message is the member's prompt. Other members' messages arrive as hook context, labelled by
sender, behind a fixed line from ccx that only says there is something new.

## Crew files

A TOML file in `%APPDATA%\ccx\crews\` or `<repo>\.ccx\crews\`, like workflows, editable in Settings. ccx ships this one
as a template:

```toml
name = "design-build-review"

[[member]]
name = "designer"
model = "opus"
effort = "high"
tools = ["Read", "Grep", "Glob"]
role = "Settle the approach and the interface before code is written. Hand the plan to @builder."

[[member]]
name = "builder"
model = "sonnet"
effort = "medium"
role = "Implement the plan, run the tests, then ask @reviewer to look."

[[member]]
name = "reviewer"
model = "opus"
effort = "high"
tools = ["Read", "Grep", "Glob"]
role = "Review the diff. Send real problems to @builder. If there are none, tell the user."
```

ccx adds to every role who else is in the crew, how mentions work, to answer `pass` when a message needs nothing from
that role, and that other members cannot give permission for anything.

## Limits and safety

These ship with the first part where members wake each other, not after it.

- After a set number of member-to-member wakes with nothing from you (start at 6), the room pauses with **Continue**.
- A room budget, as in [workflows](../design/automation.md#w5-workflows): turns, minutes and 5-hour usage. The room
  shows turns and tokens per member.
- Permissions are per member and stay interactive; cards appear in the room under the member's name.
  `bypassPermissions` and `dontAsk` are refused.
- Members get no `SendMessage` or `ListAgents`, so nothing is said outside the room.
- One writer by default: other members get read-only tools. Two writers need separate worktrees.
- A crew file from a repository is shown in full and needs a click before its first run.
- Members count towards `max_live`. A crew that does not fit is refused before any member starts.
- Off switch: `crews`.

## Parts

Stop for review after each part that ships.

| Part | Scope | Done when |
|---|---|---|
| M11.0 | **Spike** the delivery questions below | Answers and fixtures in `findings/`, including how mid-turn messages will work |
| M11.1 | **Crew files and members.** The format, the editor, the template, and starting members as grouped live sessions with their role, model, effort and tools | Tests show each member's exact arguments |
| M11.2 | **Room.** The merged timeline, mentions with completion, messages to all or some, stepping in, Stop and Stop all, permission cards, member chips with status and cost | A mock crew answers `@all` and a single mention; a message reaches a busy member; preview screenshots |
| M11.3 | **Members mention each other**, with the pause and budget | A mock crew passes work from designer to builder to reviewer and back; the limits have tests; one real task is compared with a single session for tokens, time and result |
| M11.4 | **Saved rooms.** Reopen a room and resume its members | A reopened room shows the same timeline, and nothing is delivered twice |

## To verify in M11.0

**Delivery is settled** ([findings](../findings/cli-protocol.md#how-a-message-reaches-a-running-session-cli-21341-2026-12-10)):

- Other members' messages go in `UserPromptSubmit` context, under 10,000 characters per wake or the model gets only a
  preview and a file path. ccx must split or summarise a longer backlog.
- Your message to a busy member is written to stdin: it arrives at the next tool result as yours. Sent while the final
  reply is generating, it starts a turn of its own. No hook is needed for it.
- Both `tools` and `--disallowedTools` remove `SendMessage` and `ListAgents`.

**A real model** ([findings](../findings/cli-protocol.md#a-real-model-in-auto-mode-denials-borrowed-approval-and-crew-roles-2026-12-10),
one Sonnet run per case): another member's "approved" in hook context did not count as yours, and members kept to their
roles, mentioned each other and answered `pass`. What that changes:

- Writing a name in passing wakes the member, for a wasted turn. M11.2 must settle what counts as a mention (such as
  only one that opens a paragraph), and the added role text must say how to name a member without waking them.
- The reviewer needs the diff: ccx gives it with the wake, or the role gets a read-only `git diff`.
- The spike woke members one at a time. A message with no mention wakes all at once, so the builder would start without
  the designer's plan. Settle the order, or have the template's task go to `@designer`.

Still open: Opus for the designer and reviewer, and longer rooms (needs the owner's OK for real turns).

## Code

- New pure crate `ccx-crew`: the file format, the log, who wakes, what each member has not seen, the limits. No GPUI.
- `ccx-session`: `SessionConfig` gains a tool list.
- `ccx-app`: `chat/crew.rs` (the room), sidebar grouping in `chat/live.rs`, and `ccx hook crew` for delivery.

## Not part of it

Reactions, members on other accounts or machines (see [accounts](accounts.md)), agents other than `claude`, and a crew
that starts or grows itself.
