# M11: agent crews (planned)

A saved team of agents, each with its own role, model and effort, and a room where they and you talk: `@mentions`,
messages between members and reactions.

**Gain to prove:** better finished work, or the same work for less, than one session doing all of it. The levers are a
cheaper model for routine roles, a small context per role, and a reviewer that has not seen the author's reasoning. A
crew can also easily cost several times as much, so every part is measured against a single session.

## What the CLI already gives

Checked on 2026-12-08 against `claude --help` (2.1.339), the code and [findings](../findings/cli-protocol.md). No turns
were run.

| Need | Available now |
|---|---|
| Model and effort per agent | `--model`, `--effort`; `SessionConfig` already has both |
| A role | `--append-system-prompt` (verified in stream-json mode) |
| Roles inside one session | `--agents <json or file>`: sub-agents with their own description and prompt. Model, tools and effort per agent are expected too, not checked here |
| Agents messaging each other | `SendMessage` and `ListAgents`; ccx already shows sent, received and held messages ([design](../design/sessions.md#messages-between-sessions)) |
| Limiting who they can message | A `PreToolUse` hook on `SendMessage` can refuse a recipient (done in `tools/spike_messaging.py`) |

Two facts shape the design:

- A message wakes its receiver for a whole turn, which re-reads that member's context. Chatter is the main cost.
- The system prompt is recorded on the first request (`--system-prompt-snapshot`, on by default), so editing a role
  affects new members only, or a running one after it compacts.

## Design

**Two kinds of crew from one definition.**

| | Helpers | Room |
|---|---|---|
| What runs | One session; the members are its sub-agents | One live session per member |
| Who talks | The lead hands out work and gets answers back | Any member and you |
| Cost | One process; each hand-off starts a fresh sub-agent | A process and a context per member (154 to 200 MB each) |
| For | Search, review, routine edits | Longer work where members keep their own context |

**Definition.** A TOML file in `%APPDATA%\ccx\crews\` or `<repo>\.ccx\crews\`, like workflows, editable in Settings:

```toml
name = "ship-it"
lead = "lead"                  # gets messages that mention nobody

[[member]]
name = "lead"
model = "opus"
effort = "high"
role = "Break the task down and hand it out. Do not edit files."

[[member]]
name = "builder"
model = "sonnet"
effort = "medium"
role = "Implement what the lead asks, run the tests and report."

[[member]]
name = "reviewer"
model = "opus"
effort = "high"
tools = ["Read", "Grep", "Glob"]
role = "Review the builder's diff. Report only real problems."
```

**The room is a view, and the CLI carries the messages.**

- It merges the members' messages and final replies into one timeline, by member. Each member's full transcript, with
  tool calls and diffs, stays one click away.
- **You** write `@builder …`, `@all …` or no mention (the lead). That is an ordinary prompt to that session.
- **Members** reach each other with `SendMessage`, which tells the receiver the text is from a peer. ccx does not relay
  one member's words as a prompt: the receiver would take them as yours, with your authority.
- Permission and question cards appear in the room, labelled with the member.

**Reactions** never wake anyone. Yours are marks on a message, and go along with your next message to that member. A
member could only react through a turn, so member reactions are shown only if they cost no extra turn or tool; whether
that is possible is open.

## Limits and safety

These ship with the first part that lets members message each other, not after it.

- A member can message only its own crew.
- After a set number of member messages with nothing from you (start at 6), further sends are refused and the room says
  why.
- A room budget, as in [workflows](../design/automation.md#w5-workflows): turns, minutes and 5-hour usage. **Stop all**
  interrupts every member. The room shows turns and tokens per member.
- Permissions are per member and stay interactive. `bypassPermissions` and `dontAsk` are refused. A message from a
  member never answers a permission card.
- A crew file from a repository is shown in full and needs a click before its first run, since it carries prompts and
  tool lists.
- Crew members count towards `max_live`. A crew that does not fit is refused before any member starts.
- One writer by default: other members get read-only tools. Two writers need separate worktrees.
- Off switch: `crews`.

## Parts

Stop for review after each part that ships.

| Part | Scope | Done when |
|---|---|---|
| M11.0 | **Spike and baseline.** Check the open questions below. Run a few tasks as one session and as a hand-started crew (named sessions, role pasted in) | Answers and fixtures in `findings/`; tokens, time and pass rate for both recorded; go or no-go for each kind of crew |
| M11.1 | **Roles and helpers.** Crew files, the editor, and **Start with crew**: the lead is the session, the others go in `--agents`. Sub-agent cards name the member and its model | Tests show the exact arguments; a mock run shows each member's work; token use per member recorded |
| M11.2 | **Crew sessions.** Start members as grouped live sessions with their role, model, effort, tools and name, with every limit above. Members stay running while the crew has work, then idle exit applies to the whole crew | A mock crew passes a task from lead to builder to reviewer; the limits have tests |
| M11.3 | **Room.** The merged timeline, mentions with completion, member chips with status, cards, Stop all | Preview screenshots; with four members streaming, frame time is within the [M9](parallel-sessions.md) figures |
| M11.4 | **Reactions and saved rooms.** Reopen a room and resume its members | A reaction wakes nobody (test); a reopened room shows the same timeline |

M11.1 is useful alone: it is the "crew with roles" without the chat, and the cheapest part. M11.2 and M11.3 are built
only if M11.0 shows that members talking to each other pays.

## To verify in M11.0

Needs real turns: state the account, number of turns and run time, and wait for the owner's OK.

- `--agents` in stream-json mode: that `model`, `effort` and `tools` apply, and what `--forward-subagent-text` adds.
- `--tools` on a member: that `SendMessage` and `ListAgents` can be kept.
- Whether members with different tool lists or permission modes have their messages held.
- Whether a named session that has had no turn can be messaged.
- Which names are allowed, so two running crews can both have a `reviewer`.
- Whether the hook sees every send, including a subscription (`notify_when_idle`).
- Whether members follow their roles and answer through `SendMessage` rather than only in their own transcript.

## Code

- `ccx-workflow` or a new pure crate `ccx-crew`: the file format, limits and the merged timeline. No GPUI.
- `ccx-session`: `SessionConfig` gains `agents` and `tools`.
- `ccx-app`: `chat/crew.rs` (the room), sidebar grouping in `chat/live.rs`, and `ccx hook crew` for the recipient and
  message limits.

## Not part of it

Members on other accounts or machines (see [accounts](accounts.md) and step 5 of [multi-session](multi-session.md)),
agents other than `claude`, and a crew that starts or grows itself.
